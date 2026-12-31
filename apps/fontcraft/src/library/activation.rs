//! Font activation in the window: the activation worker over the library's snapshots, each
//! family's activation summary for the views and the badges, and the changes the activation
//! commands ask for.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use craft::font_catalog::Source;
use craft::font_catalog::{Catalog, FontEnv, font_store_dir};
use craft::font_store::OsFontFolder;
use craft::settings::paths::{self, Probe};
use craft::ui::contract::{Politeness, announce};
use craft::ui::runtime::env::Label;
use craft_font_activation::conflicts::{Origin as PlaceOrigin, Places, system_catalog};
use craft_font_activation::ledger::{BACKUP, LEDGER};
use craft_font_activation::lock::ActivationLock;
use craft_font_activation::{
    ActivationService, ActivationState, Blocked, Config, Disabled, FaceState, FileState, LedgerFile, LedgerStore, OsFonts, Progress, ReadOnly,
    Refused, Request, Unavailable,
};
use craft_font_library::{ActivationIndex, FaceActivity, FaceId, FamilyKey, Origin, Snapshot, Stamp, Status, View};

use super::Library;
use super::copies::{active_from, shown_file};
use crate::prefs::{self, DataPlace};
use crate::words::LibraryWords;

/// The folder of the record of the activated fonts, or `None` where there is none. A portable copy
/// first takes over the record it kept in the platform's folder up to version 0.2. When that fails
/// the fonts in it are not known, so the folder must not be used in this run: a record started
/// there would keep the old one from being taken over the next time.
pub fn record_dir(place: &DataPlace) -> io::Result<Option<PathBuf>> {
    let (old, installed) = old_record();
    record_dir_from(place, old.as_deref(), installed.as_deref())
}

/// The folder of the record up to version 0.2, and the settings file of an installed app.
fn old_record() -> (Option<PathBuf>, Option<PathBuf>) {
    let old = paths::data_dir(prefs::SETTINGS_ID).map(|data| data.join(craft_font_activation::FOLDER));
    let installed = Probe::default().platform_config_dir.map(|config| config.join(prefs::SETTINGS_ID).join("config.toml"));
    (old, installed)
}

/// [`record_dir`] with the `old` record's folder, and the settings file of an `installed` app.
fn record_dir_from(place: &DataPlace, old: Option<&Path>, installed: Option<&Path>) -> io::Result<Option<PathBuf>> {
    let DataPlace::At { activation: Some(dir), portable, .. } = place else { return Ok(None) };
    if let (Some(_), Some(old), Some(installed)) = (portable, old, installed) {
        take_over_record(old, installed, dir)?;
    }
    Ok(Some(dir.clone()))
}

/// The folder of the old record, when a portable copy left it alone because FontCraft is installed
/// too and it lists fonts the copy's own record doesn't: the fonts of the installed app, or ones a
/// portable copy activated in 0.2 before the app's settings were left behind. The copy can't turn
/// them off.
pub fn left_on_old_record(place: &DataPlace) -> Option<PathBuf> {
    let (old, installed) = old_record();
    left_from(place, old.as_deref(), installed.as_deref())
}

/// [`left_on_old_record`] with the `old` record's folder, and the settings file of an `installed` app.
fn left_from(place: &DataPlace, old: Option<&Path>, installed: Option<&Path>) -> Option<PathBuf> {
    let DataPlace::At { activation: Some(dir), portable: Some(_), .. } = place else { return None };
    if !installed?.try_exists().unwrap_or(false) {
        return None;
    }
    let old = old?;
    let own = LedgerStore::new(dir).load().unwrap_or_default();
    let left = LedgerStore::new(old).load().ok()?.files.iter().any(|f| f.state == FileState::Active && own.file(&f.path).is_none());
    left.then(|| old.to_path_buf())
}

/// The fonts this copy activated while it was portable, which it left on that record as it went back
/// to the user's folders: they are still active, and the user's record doesn't have them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftPortable {
    /// The folder of the record.
    pub record: PathBuf,
    /// The folder of the library's data the copy had then.
    library: PathBuf,
    /// How many fonts are on the record.
    pub fonts: usize,
    /// The files they are in.
    files: Vec<PathBuf>,
}

impl LeftPortable {
    /// What this copy left behind, if anything.
    pub fn find() -> Option<LeftPortable> {
        LeftPortable::at(&prefs::left_portable_place()?)
    }

    /// What is on the record of `place`. A record a copy still manages is not left behind: it runs
    /// on after its markers were deleted.
    pub(super) fn at(place: &DataPlace) -> Option<LeftPortable> {
        let DataPlace::At { activation: Some(record), library, .. } = place else { return None };
        let ledger = match LedgerStore::new(record).load() {
            Ok(ledger) => ledger,
            Err(e) => {
                log::warn!("the record of the fonts activated in the portable version can't be read: {e:?}");
                return None;
            }
        };
        if ledger.files.is_empty() || !ActivationLock::acquire(record).held() {
            return None;
        }
        let files: Vec<PathBuf> = ledger.files.into_iter().map(|file| file.path).collect();
        Some(LeftPortable { record: record.clone(), library: library.clone(), fonts: ledger.intents.len().max(files.len()), files })
    }

    /// The folders a library of `roots` needs to have the fonts: the ones the portable copy's library
    /// had them from, or else the folders the files are in.
    pub fn folders(&self, roots: &[PathBuf]) -> Vec<PathBuf> {
        let theirs = super::roots_of(&craft_font_library::MarksStore::open(&self.library));
        let mut folders: Vec<PathBuf> = Vec::new();
        for file in self.files.iter().filter(|file| file.exists()) {
            if roots.iter().chain(&folders).any(|root| file.starts_with(root)) {
                continue;
            }
            let from = theirs.iter().find(|root| file.starts_with(root)).map(PathBuf::as_path);
            folders.extend(from.or_else(|| file.parent()).map(Path::to_path_buf));
        }
        folders
    }
}

/// Deactivates every font on the record in the folder `record`, as [`record_dir`] found it, and
/// returns how many files that were; `None` without a record. A folder that can't be looked at,
/// or a file where it should be, is an error: the fonts on it may still be active.
pub fn deactivate_recorded(record: io::Result<Option<PathBuf>>, os: &dyn OsFonts) -> Result<Option<usize>, String> {
    let dir = record.map_err(|e| format!("the record of the activated fonts could not be read: {e}"))?;
    let Some(dir) = dir else { return Ok(None) };
    match std::fs::metadata(&dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(format!("the record of the activated fonts is not a folder: {}", dir.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("the record of the activated fonts could not be read: {e}")),
    }
    craft_font_activation::deactivate_everything(dir, os).map(Some)
}

/// The file in the old record's folder that says a portable copy took the record over.
const TAKEN_OVER: &str = "taken-over.txt";

/// Copies the record of the activated fonts, with its backup, from `old` to a portable copy's own
/// folder `dir`: without it the fonts it activated would stay active with nothing in the app to turn
/// them off. Only while `dir` is not there yet, and not when there are `installed` settings, as the
/// record is then the installed app's, or when another portable copy took it over (it says so in
/// `old`), as two copies would then change the same fonts from two records. Nothing is copied while
/// another process manages the old record. `dir` appears once the copy is whole, so a copy cut
/// short is made again, and of two starts at once the second changes nothing. Whatever can't be
/// looked at is an error, not an absent record: the record is then taken over the next time.
fn take_over_record(old: &Path, installed: &Path, dir: &Path) -> io::Result<()> {
    let nothing_to_take = || -> io::Result<bool> {
        Ok(dir.try_exists()?
            || installed.try_exists()?
            || old.join(TAKEN_OVER).try_exists()?
            || !(old.join(LEDGER).try_exists()? || old.join(BACKUP).try_exists()?))
    };
    if nothing_to_take()? {
        return Ok(());
    }
    // Held until the copy is made, so a process that manages the old record can't change it meanwhile.
    let _lock = match ActivationLock::acquire(old) {
        lock if lock.held() => lock,
        ActivationLock::Failed(why) => return Err(io::Error::other(why)),
        _ => return Err(io::Error::new(io::ErrorKind::WouldBlock, "another copy of FontCraft manages the old record")),
    };
    if nothing_to_take()? {
        return Ok(());
    }
    let part = dir.with_extension(format!("part-{}", std::process::id()));
    let copied = copy_record(old, &part).and_then(|()| std::fs::rename(&part, dir));
    if copied.is_err() {
        // What is left of the copy is of no use, and the old record is still whole.
        let _ = std::fs::remove_dir_all(&part);
        if dir.try_exists().unwrap_or(false) {
            return Ok(());
        }
    } else if let Err(e) = craft::atomic::atomic_write(
        &old.join(TAKEN_OVER),
        format!("Taken over by the portable copy with its record in {}\n", dir.display()).as_bytes(),
    ) {
        log::warn!("the old record of the activated fonts could not be marked as taken over: {e}");
    }
    copied
}

fn copy_record(old: &Path, new: &Path) -> io::Result<()> {
    std::fs::create_dir_all(new)?;
    for name in [LEDGER, BACKUP] {
        match std::fs::read(old.join(name)) {
            Ok(bytes) => craft::atomic::atomic_write(&new.join(name), &bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// What the worker needs from the app, before it starts.
pub struct Setup {
    os: Box<dyn OsFonts>,
    dir: PathBuf,
    catalog: Catalog,
    places: Places,
    link_dir: Option<PathBuf>,
    scratch: Option<Scratch>,
    /// The fonts installed on the system and in the font store, which the library lists beside
    /// its own.
    installed: Arc<Catalog>,
    /// The font store's folder, where its record of what it installed is.
    store_dir: Option<PathBuf>,
    /// The old record that lists fonts this copy can't turn off ([`left_on_old_record`]).
    elsewhere: Option<PathBuf>,
    /// The fonts left active when this copy stopped being portable.
    left_portable: Option<LeftPortable>,
}

impl Setup {
    /// The backend of this system with its ledger where `place` says; the `Disabled`
    /// backend when the settings keep nothing (`place` is `Nowhere`) or there is no data folder, and
    /// one that says why when a portable copy's old record can't be taken over.
    pub fn for_app(place: &DataPlace) -> Setup {
        let (dir, why) = match record_dir(place) {
            Ok(dir) => (dir, None),
            Err(e) => {
                log::error!("activation is off until the next start: the old record of the activated fonts could not be taken over: {e}");
                let why = format!("the record of the fonts activated before could not be taken over ({e}); restart FontCraft to try again");
                (None, Some(why))
            }
        };
        let env = crate::fonts::environment(FontEnv::from_process(), place);
        let store = OsFontFolder::for_env(&env).ok().map(|folder| folder.dir().to_path_buf());
        let places = Places::for_env(&env, store);
        let installed = crate::fonts::catalog(place);
        let store_dir = font_store_dir(&env);
        let Some(dir) = dir else { return Setup::disabled(places, installed, store_dir, why) };
        let (os, link_dir) = system_backend();
        let elsewhere = left_on_old_record(place);
        let left_portable = LeftPortable::find();
        Setup { os, dir, catalog: system_catalog(), places, link_dir, scratch: None, installed, store_dir, elsewhere, left_portable }
    }

    /// Activation that changes nothing, with its ledger in a scratch folder that goes when the
    /// worker does. The window says `why` it is off, else that the configuration has it off.
    fn disabled(places: Places, installed: Arc<Catalog>, store_dir: Option<PathBuf>, why: Option<String>) -> Setup {
        let scratch = Scratch(std::env::temp_dir().join(format!("fontcraft-activation-{}", std::process::id())));
        Setup {
            os: match why {
                Some(why) => Box::new(Unavailable::new(why)),
                None => Box::new(Disabled),
            },
            dir: scratch.0.clone(),
            catalog: Catalog::of_files(Vec::new()),
            places,
            link_dir: None,
            scratch: Some(scratch),
            installed,
            store_dir,
            elsewhere: None,
            left_portable: None,
        }
    }

    /// The backend `os` with its ledger in `dir`, and the font files `installed` on the system.
    #[cfg(test)]
    pub fn with_installed(os: Box<dyn OsFonts>, dir: PathBuf, installed: Vec<PathBuf>) -> Setup {
        let env = FontEnv::from_process();
        Setup {
            os,
            dir,
            catalog: Catalog::of_files(installed.clone()),
            places: Places::for_env(&env, None),
            link_dir: None,
            scratch: None,
            installed: Arc::new(Catalog::of_files(installed)),
            store_dir: None,
            elsewhere: None,
            left_portable: None,
        }
    }

    /// The font store's folder.
    pub fn store_dir(&self) -> Option<PathBuf> {
        self.store_dir.clone()
    }

    /// What the library needs to list the installed fonts beside its own; the worker takes the
    /// rest.
    pub fn installed_fonts(&self) -> InstalledFonts {
        let mut fonts = InstalledFonts {
            catalog: Arc::clone(&self.installed),
            places: self.places.clone(),
            link_dir: self.link_dir.clone(),
            ledger: self.scratch.is_none().then(|| LedgerStore::new(&self.dir)),
            ours: HashSet::new(),
            unread: None,
            seen: None,
            since: Instant::now(),
        };
        // The scan lists the files that are registered as it begins.
        fonts.read_ledger(false);
        fonts.catalog.scan_in_background();
        fonts
    }
}

/// The fonts installed on the system and in the font store, as the library service reads them:
/// every installed file outside what activation put in place. The service sets aside the files in
/// the library's folders itself, so removing a folder needs no new list.
pub struct InstalledFonts {
    catalog: Arc<Catalog>,
    places: Places,
    link_dir: Option<PathBuf>,
    /// The activation ledger, whose files are the library's own.
    ledger: Option<LedgerStore>,
    /// Those files, in this system's spelling, with the ones turned off since the catalog's
    /// generation began: its scan still lists them.
    ours: HashSet<PathBuf>,
    /// The stamp of the ledger that could not be read for the last list.
    unread: Option<Option<Stamp>>,
    /// The catalog generation and library folders the list was last sent for.
    seen: Option<(u64, Vec<PathBuf>)>,
    /// When the catalog's first scan was asked for.
    since: Instant,
}

impl InstalledFonts {
    /// Whether the catalog's first scan has ended.
    pub fn ready(&self) -> bool {
        self.catalog.is_ready()
    }

    /// When the catalog's first scan was asked for.
    pub fn since(&self) -> Instant {
        self.since
    }

    /// The installed files and where each came from, when the catalog's first scan is done and
    /// the catalog or the library folders `roots` changed since the last list, or a ledger that could
    /// not be read for it changed; `None` while there is nothing new to send. The first list goes out
    /// even when empty, so it clears the cached one, and an unchanged list goes out again when the
    /// catalog moved: the service looks at each file again, and reads one rewritten in place.
    pub fn changed(&mut self, roots: &[PathBuf]) -> Option<Vec<(PathBuf, Origin)>> {
        if !self.catalog.is_ready() {
            return None;
        }
        let key = (self.catalog.generation(), roots.to_vec());
        let restored = self.unread.is_some_and(|unread| self.ledger.as_ref().is_some_and(|store| store.stamp() != unread));
        if self.seen.as_ref() == Some(&key) && !restored {
            return None;
        }
        let relisted = self.seen.as_ref().is_some_and(|(generation, _)| *generation != key.0);
        self.seen = Some(key);
        self.read_ledger(relisted);
        let mut files: Vec<(PathBuf, Origin)> = Vec::new();
        for face in self.catalog.scanned_faces() {
            let Some(path) = face.path else { continue };
            let origin = match face.source {
                Source::Store => Origin::Store,
                Source::System if self.places.origin(&path) == PlaceOrigin::FontStore => Origin::Store,
                Source::System => Origin::System,
                _ => continue,
            };
            files.push((path, origin));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        files.dedup_by(|a, b| a.0 == b.0);
        let names: HashSet<&OsStr> = self.ours.iter().filter_map(|own| own.file_name()).collect();
        files.retain(|(path, _)| !self.is_ours(path, &names));
        Some(files)
    }

    /// Adds the files activation registered, under every path the system may list them by; `relisted`
    /// drops those of an older list first, once the ledger is read.
    fn read_ledger(&mut self, relisted: bool) {
        let Some(store) = &self.ledger else { return };
        let stamp = store.stamp();
        match store.load() {
            Ok(ledger) => {
                self.unread = None;
                if relisted {
                    self.ours.clear();
                }
                self.ours.extend(ledger.files.iter().flat_map(LedgerFile::listed_as).map(|path| self.places.spelling(path)));
            }
            Err(_) => self.unread = Some(stamp),
        }
    }

    /// Whether activation registered the file the system lists at `path`: by that path, or by one
    /// that leads to it through a linked folder. Links are looked up only for a file with one of
    /// `names`, the names of our files, as that reads the disk.
    fn is_ours(&self, path: &Path, names: &HashSet<&OsStr>) -> bool {
        if self.link_dir.as_ref().is_some_and(|dir| path.starts_with(dir)) {
            return true;
        }
        let path = self.places.spelling(path);
        let same_name = |own: &&PathBuf| own.file_name() == path.file_name();
        let leads_here = |own: &PathBuf| own.canonicalize().is_ok_and(|real| self.places.spelling(&real) == path);
        self.ours.contains(&path) || (path.file_name().is_some_and(|name| names.contains(name)) && self.ours.iter().filter(same_name).any(leads_here))
    }
}

/// This system's backend, and its folder of links in the user's fonts where it has one.
#[cfg(target_os = "macos")]
fn system_backend() -> (Box<dyn OsFonts>, Option<PathBuf>) {
    (Box::new(craft_font_activation::backend::MacOs::new()), None)
}

/// This system's backend, and its folder of links in the user's fonts where it has one.
#[cfg(windows)]
fn system_backend() -> (Box<dyn OsFonts>, Option<PathBuf>) {
    (Box::new(craft_font_activation::backend::Windows::new()), None)
}

/// This system's backend, and its folder of links in the user's fonts where it has one.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
fn system_backend() -> (Box<dyn OsFonts>, Option<PathBuf>) {
    let linux = craft_font_activation::backend::Linux::from_process();
    let link_dir = linux.folder().map(Path::to_path_buf);
    (Box::new(linux), link_dir)
}

/// A system without a backend: activation says it is unsupported.
#[cfg(not(any(target_os = "macos", windows, all(unix, not(any(target_os = "ios", target_os = "android"))))))]
fn system_backend() -> (Box<dyn OsFonts>, Option<PathBuf>) {
    (Box::new(Disabled), None)
}

/// A folder of the worker's own, removed when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The faces of the last request, until none of them waits.
struct Batch {
    activate: bool,
    /// Each with the file it is to be active from, where it was active before and one was asked for
    /// by name.
    faces: Vec<(FaceId, Option<PathBuf>)>,
}

/// The result of a finished request, for the live region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// It activated; else it deactivated.
    pub activate: bool,
    /// The faces that ended where the request asked.
    pub done: usize,
    /// The faces that did not.
    pub skipped: usize,
}

/// The least fonts whose activation or deactivation shows that it goes on, and the least files of
/// it that show how far it has come: fewer are done before a bar could be read.
const SHOWS_PROGRESS: usize = 10;

/// Many fonts being activated or deactivated, for the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Underway {
    /// They are being activated; else deactivated.
    pub activate: bool,
    /// How many files are done, and of how many, once the system has answered for some. A file
    /// holds at least one font.
    pub counts: Option<(usize, usize)>,
}

/// What the status bar shows of `step` of the system calls, which counts files. `asked` is the
/// direction and number of the fonts of the request followed. Many files show how far it has come;
/// many fonts in few files, which one font each could not fill, show that it goes on.
fn step_underway(step: Progress, asked: Option<(bool, usize)>) -> Option<Underway> {
    if step.total >= SHOWS_PROGRESS {
        let counts = (step.done > 0).then_some((step.done, step.total));
        return Some(Underway { activate: step.activate, counts });
    }
    asked
        .is_some_and(|(activate, fonts)| activate == step.activate && fonts >= SHOWS_PROGRESS)
        .then_some(Underway { activate: step.activate, counts: None })
}

/// The activation worker and what the window reads of it.
pub struct Activation {
    service: ActivationService,
    state: Arc<ActivationState>,
    /// The snapshot generation and unavailable folders the worker last heard of.
    sent: (u64, Vec<PathBuf>),
    index: Arc<ActivationIndex>,
    /// The state and snapshot generations the index was made from.
    index_key: (u64, u64),
    batch: Option<Batch>,
    outcome: Option<Outcome>,
    /// The old record whose fonts this copy can't turn off ([`left_on_old_record`]).
    elsewhere: Option<PathBuf>,
    /// The fonts left active when this copy stopped being portable, until the user is asked.
    pub(super) left_portable: Option<LeftPortable>,
    // Dropped after the service, whose worker holds the folder.
    _scratch: Option<Scratch>,
}

impl Activation {
    /// Starts the worker of `setup` over `snapshot`; it calls `wake` when it publishes a state.
    pub fn start(setup: Setup, snapshot: Arc<Snapshot>, wake: craft_font_library::Wake) -> Activation {
        let Setup { os, dir, catalog, places, link_dir, scratch, elsewhere, left_portable, .. } = setup;
        let generation = snapshot.generation;
        let service = ActivationService::start(Config { dir, os, catalog, places, link_dir, snapshot }, wake);
        Activation {
            state: service.state(),
            service,
            sent: (generation, Vec::new()),
            index: Arc::new(ActivationIndex::default()),
            index_key: (u64::MAX, u64::MAX),
            batch: None,
            outcome: None,
            elsewhere,
            left_portable,
            _scratch: scratch,
        }
    }

    /// The old record whose fonts this copy can't turn off, if it left one alone.
    pub fn elsewhere(&self) -> Option<&Path> {
        self.elsewhere.as_deref()
    }

    /// Tells the worker about a new library snapshot `library`, reads its newest state, and makes
    /// the index of `shown` again when either changed. Returns whether the index changed.
    /// [`Activation::settle_batch`] follows it.
    pub fn sync(&mut self, library: &Arc<Snapshot>, status: &Status, shown: &Snapshot) -> bool {
        if self.sent.0 != library.generation || self.sent.1 != status.unavailable {
            self.sent = (library.generation, status.unavailable.clone());
            self.service.send(Request::LibraryChanged(Arc::clone(library), status.clone()));
        }
        self.state = self.service.state();
        let key = (self.state.generation, shown.generation);
        if key == self.index_key {
            return false;
        }
        self.index_key = key;
        let state = &self.state;
        self.index = Arc::new(ActivationIndex::build(shown, |face| activity(state.face(face))));
        true
    }

    /// Counts the result of the last request once none of its faces waits for the worker or is
    /// `moving` to a file asked for.
    pub(super) fn settle_batch(&mut self, moving: impl Fn(FaceId) -> bool) {
        let Some(batch) = &self.batch else { return };
        if batch.faces.iter().any(|(face, _)| *self.state.face(*face) == FaceState::Pending || moving(*face)) {
            return;
        }
        let reached = |face: FaceId, file: Option<&Path>| match (batch.activate, self.state.face(face)) {
            // One left active from another of its files is not where the request asked.
            (true, FaceState::Active | FaceState::Implied) => file.is_none_or(|file| active_from(&self.state, face, file)),
            (false, FaceState::Inactive | FaceState::Implied) => true,
            _ => false,
        };
        let done = batch.faces.iter().filter(|(face, file)| reached(*face, file.as_deref())).count();
        self.outcome = Some(Outcome { activate: batch.activate, done, skipped: batch.faces.len() - done });
        self.batch = None;
    }

    /// The activation or deactivation of many fonts that is under way. One that waits for an answer
    /// of the user's is not.
    pub fn underway(&self) -> Option<Underway> {
        if !self.service.is_running() {
            return None;
        }
        // A file can hold many fonts: a step of few files still belongs to the fonts asked for.
        let asked = self.batch.as_ref().map(|batch| (batch.activate, batch.faces.len()));
        if let Some(shown) = self.service.progress().and_then(|step| step_underway(step, asked)) {
            return Some(shown);
        }
        // Nothing is asked of the user before a deactivation, so its fonts wait for the worker alone.
        let batch = self.batch.as_ref().filter(|batch| !batch.activate && batch.faces.len() >= SHOWS_PROGRESS)?;
        let waits = batch.faces.iter().any(|(face, _)| *self.state.face(*face) == FaceState::Pending);
        waits.then_some(Underway { activate: false, counts: None })
    }

    /// The summary of every family of the shown snapshot.
    pub fn index(&self) -> &Arc<ActivationIndex> {
        &self.index
    }

    /// The state as last read.
    pub fn state(&self) -> &ActivationState {
        &self.state
    }

    /// The state as last read, to keep.
    pub fn state_arc(&self) -> Arc<ActivationState> {
        Arc::clone(&self.state)
    }

    /// The state the worker published last, which may be newer than [`Activation::state`].
    pub(super) fn latest_state(&self) -> Arc<ActivationState> {
        self.service.state()
    }

    /// Why activation can't be changed now, in the words of `words`; `None` while it can.
    pub fn refused(&self, words: &LibraryWords) -> Option<Label> {
        let label = match self.state.refused.as_ref()? {
            Refused::ReadOnly(ReadOnly::OtherInstance) => words.activation_elsewhere.clone(),
            Refused::ReadOnly(why) => Label::from(words.activation_read_only.fill(&[("reason", &why.to_string())]).to_string()),
            Refused::Unsupported(why) => Label::from(words.activation_unsupported.fill(&[("reason", why)]).to_string()),
        };
        Some(label)
    }

    /// Asks the worker to deactivate `faces`.
    fn deactivate(&mut self, faces: Vec<FaceId>) {
        if faces.is_empty() {
            return;
        }
        self.track(false, faces.clone());
        self.request(Request::Deactivate(faces));
    }

    /// Makes `faces` the ones whose result is announced once they are activated, or deactivated.
    fn track(&mut self, activate: bool, faces: Vec<FaceId>) {
        self.batch = Some(Batch { activate, faces: faces.into_iter().map(|face| (face, None)).collect() });
    }

    /// Counts those of `asks` that [`Activation::track`] follows and that are active already as
    /// activated only once they are active from the file beside them.
    pub(super) fn expect_from(&mut self, asks: &[(FaceId, Option<PathBuf>)]) {
        let Some(batch) = &mut self.batch else { return };
        let active: HashSet<FaceId> = self.state.registered().values().flatten().copied().collect();
        let files: HashMap<FaceId, &PathBuf> = asks.iter().filter_map(|(face, file)| Some((*face, file.as_ref()?))).collect();
        for (face, file) in batch.faces.iter_mut().filter(|(face, _)| active.contains(face)) {
            if let Some(asked) = files.get(face) {
                *file = Some(PathBuf::clone(asked));
            }
        }
    }

    /// Asks the worker to deactivate every face.
    fn deactivate_all(&mut self) {
        let faces: Vec<FaceId> =
            self.state.faces().filter(|(_, state)| !matches!(state, FaceState::Installed | FaceState::Implied)).map(|(id, _)| id).collect();
        self.batch = None;
        if !faces.is_empty() {
            self.track(false, faces);
        }
        self.service.send(Request::DeactivateAll);
        self.state = self.service.state();
    }

    /// Sends `request` to the worker as it is: the answers to a decision and the commands that
    /// need no bookkeeping here.
    pub fn request(&mut self, request: Request) {
        self.service.send(request);
        self.state = self.service.state();
    }

    /// Reads the worker's newest state from another thread.
    pub(super) fn state_reader(&self) -> impl Fn() -> Arc<ActivationState> + Send + Sync + use<> {
        self.service.state_reader()
    }

    /// Whether the worker still handles requests.
    pub(super) fn is_running(&self) -> bool {
        self.service.is_running()
    }

    /// What the app does as it quits; see [`ActivationService::quit`].
    pub fn quit(&self, deactivate_all: bool) -> bool {
        self.service.quit(deactivate_all)
    }

    /// The result of the last request once it finished, once.
    pub fn take_outcome(&mut self) -> Option<Outcome> {
        self.outcome.take()
    }

    /// Whether the worker has requests to handle ([`ActivationService::working`]).
    pub fn working(&self) -> bool {
        self.service.working()
    }

    /// Waits until the worker handled every request, at most `timeout`.
    #[cfg(test)]
    pub fn wait_idle(&self, timeout: std::time::Duration) -> bool {
        self.service.wait_idle(timeout)
    }
}

/// Where `state` stands for views, smart filters and badges.
pub fn activity(state: &FaceState) -> FaceActivity {
    match state {
        FaceState::Inactive => FaceActivity::Inactive,
        FaceState::Pending => FaceActivity::Pending,
        FaceState::Active => FaceActivity::Active,
        FaceState::Implied => FaceActivity::Implied,
        FaceState::Installed => FaceActivity::Installed,
        FaceState::Waiting(_) => FaceActivity::Waiting,
        FaceState::Blocked(Blocked::Conflict(_)) => FaceActivity::Conflict,
        FaceState::Blocked(Blocked::Damaged(_)) => FaceActivity::Damaged,
        FaceState::Failed(_) => FaceActivity::Failed,
        FaceState::Unsupported(_) => FaceActivity::Unsupported,
    }
}

/// Whether activation can change a face in `state`: an installed or unsupported font is left as
/// it is.
pub(crate) fn changeable(state: &FaceState) -> bool {
    !matches!(state, FaceState::Installed | FaceState::Unsupported(_))
}

/// Whether a face in `state` counts as on for a toggle: active, or wanted active.
pub(crate) fn wanted(state: &FaceState) -> bool {
    matches!(
        state,
        FaceState::Active | FaceState::Implied | FaceState::Pending | FaceState::Waiting(_) | FaceState::Blocked(_) | FaceState::Failed(_)
    )
}

/// How many fonts one request may turn on before the user is asked to confirm it.
pub(crate) const ASK_ABOVE: usize = 50;

/// What an activation command acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// These families.
    Families(Vec<FamilyKey>),
    /// These faces.
    Faces(Vec<FaceId>),
    /// The faces a sidebar view holds now.
    View(View),
}

/// What an activation command does to its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Activate,
    Deactivate,
    /// Deactivate when every face that can be is active or wanted, else activate.
    Toggle,
}

impl Library {
    /// The library faces `target` stands for now. A collection, a tag or the favourites gives the
    /// faces it holds, a folder the faces with a copy in it, any other view all faces of its
    /// families. Faces with no copy in the library's folders are left out: activation never
    /// changes an installed font.
    pub(crate) fn target_faces(&mut self, target: &Target) -> Vec<FaceId> {
        let snapshot = Arc::clone(&self.snapshot);
        let mut faces = self.faces_of_target(&snapshot, target);
        faces.retain(|&face| snapshot.face(face).is_some_and(|face| face.in_library()));
        faces
    }

    /// Whether the selection holds families and none of them has a face in the library.
    pub(crate) fn selection_installed_only(&self) -> bool {
        let installed = |key: &FamilyKey| self.snapshot.family(key).is_some_and(|family| !family.in_library());
        !self.selection.items.is_empty() && self.selection.items.iter().all(installed)
    }

    /// How many faces of `target` are installed on the system and not in the library, which
    /// activation leaves alone.
    pub(crate) fn outside_library_count(&mut self, target: &Target) -> u32 {
        let snapshot = Arc::clone(&self.snapshot);
        let faces = self.faces_of_target(&snapshot, target);
        let outside = faces.iter().filter(|&&face| snapshot.face(face).is_some_and(|face| !face.in_library())).count();
        u32::try_from(outside).unwrap_or(u32::MAX)
    }

    /// Whether `target` holds faces and none of them is in the library.
    pub(crate) fn installed_only(&mut self, target: &Target) -> bool {
        let snapshot = Arc::clone(&self.snapshot);
        let faces = self.faces_of_target(&snapshot, target);
        !faces.is_empty() && faces.iter().all(|&face| snapshot.face(face).is_some_and(|face| !face.in_library()))
    }

    fn faces_of_target(&mut self, snapshot: &Snapshot, target: &Target) -> Vec<FaceId> {
        let present = |faces: &[FaceId]| faces.iter().copied().filter(|&face| snapshot.face(face).is_some()).collect();
        let data = self.marks.data();
        match target {
            Target::Families(keys) => super::view::faces_of(snapshot, keys),
            Target::Faces(faces) => present(faces),
            Target::View(View::Collection(id)) => data.collections.iter().find(|c| c.id == *id).map_or_else(Vec::new, |c| present(&c.members)),
            Target::View(View::Tag(id)) => data.tags.iter().find(|t| t.id == *id).map_or_else(Vec::new, |t| present(&t.members)),
            Target::View(View::Favourites) => present(&data.favourites),
            Target::View(View::Folder(path)) => faces_in(snapshot, path),
            Target::View(view) => {
                let results = self.query.view(snapshot, &self.marks, view);
                let keys: Vec<FamilyKey> = results.keys(snapshot).cloned().collect();
                super::view::faces_of(snapshot, &keys)
            }
        }
    }

    /// Whether the system may be using the file at `path`: it is installed there, in a library
    /// folder or through a link, or activation registered it or can't tell
    /// ([`ActivationState::may_use`]), as the worker published last. Such a file is not to be moved
    /// or deleted. What is installed is known once [`Library::knows_installed`] holds.
    pub(crate) fn file_in_use(&self, path: &Path) -> bool {
        self.is_installed(path) || self.activation.latest_state().may_use(path)
    }

    /// Carries out `change` on the faces of `target` that activation can change.
    pub(crate) fn change_activation(&mut self, target: &Target, change: Change) {
        if self.activation.state().refused.is_some() {
            return;
        }
        let state = Arc::clone(&self.activation.state);
        let faces: Vec<FaceId> = self.target_faces(target).into_iter().filter(|&face| changeable(state.face(face))).collect();
        let activate = match change {
            Change::Activate => true,
            Change::Deactivate => false,
            Change::Toggle => !faces.iter().all(|&face| wanted(state.face(face))),
        };
        // Many fonts turned on at once is asked about first, so a click on a big folder or view
        // doesn't do it by accident.
        let newly = faces.iter().filter(|&&face| !wanted(state.face(face))).count();
        // Fonts turned on from a folder are turned on from that folder's files.
        let folder = match target {
            Target::View(View::Folder(path)) => Some(path.clone()),
            Target::Families(_) | Target::Faces(_) => self.shown_folder().map(Path::to_path_buf),
            Target::View(_) => None,
        };
        if activate && newly > ASK_ABOVE {
            self.ask(super::Action::AskActivate(faces, folder));
            return;
        }
        if activate {
            self.activate_from(faces, folder.as_deref());
        } else {
            let off: HashSet<FaceId> = faces.iter().copied().collect();
            self.copies.call_off(|face, _| off.contains(&face));
            self.trash.call_off(|face| off.contains(&face));
            self.activation.deactivate(faces);
        }
    }

    /// Activates `faces` once the user confirmed it: those activation can still change, from
    /// `folder`'s files where it has them.
    pub(crate) fn activate_confirmed(&mut self, faces: Vec<FaceId>, folder: Option<&Path>) {
        if self.activation.state().refused.is_some() {
            return;
        }
        let state = Arc::clone(&self.activation.state);
        let faces: Vec<FaceId> = faces.into_iter().filter(|&face| changeable(state.face(face))).collect();
        self.activate_from(faces, folder);
    }

    /// Activates `faces` in one request. A face with a file in `folder` is activated from the one
    /// the folder's view shows ([`shown_file`]). When the worker would use another, as the library
    /// lists another first or another is active, that file becomes the copy the face uses from then
    /// on, as Use This Copy makes it. A face without one that is on its way to another folder's
    /// file goes on to that.
    fn activate_from(&mut self, faces: Vec<FaceId>, folder: Option<&Path>) {
        if faces.is_empty() {
            return;
        }
        let snapshot = Arc::clone(&self.snapshot);
        let state = self.activation.state_arc();
        let (mut asks, mut picks) = (Vec::new(), Vec::new());
        for &face in &faces {
            let shown = folder.zip(snapshot.face(face)).and_then(|(folder, record)| {
                let (file, _) = shown_file(&snapshot, &state, &[record], Some(folder))?;
                // A file on its way to the trash is not activated; another copy of the font may be.
                (file.key.path.starts_with(folder) && !self.trash.leaving(&file.key.path)).then_some((record, &file.key.path))
            });
            asks.push((face, shown.map(|(_, path)| path.clone())));
            let Some((record, path)) = shown else { continue };
            let first = snapshot.preferred(record).is_some_and(|(file, _)| file.key.path == *path);
            let active = state.registered().values().any(|faces| faces.contains(&face));
            if !active_from(&state, face, path) && (!first || active || self.copies.moving(face)) {
                picks.push((face, path.clone()));
            }
        }
        self.activation.track(true, faces);
        self.choose_copies(&picks);
        self.activate_each(asks);
    }

    /// Deactivates every face.
    pub(crate) fn deactivate_all(&mut self) {
        if self.activation.state().refused.is_none() {
            self.copies.call_off(|_, _| true);
            self.trash.call_off(|_| true);
            self.activation.deactivate_all();
        }
    }

    /// Announces the result of the last activation request once it finished.
    pub fn announce_activation(&mut self, ctx: &craft::egui::Context, words: &LibraryWords, format: &craft::i18n::Format) {
        super::activation_ui::announce_changes(self, ctx, words, format);
        let Some(outcome) = self.activation.take_outcome() else { return };
        let done = outcome.done as u64;
        let template = if outcome.activate { &words.fonts_activated } else { &words.fonts_deactivated };
        let mut text = template.text(done, &format.integer(done)).to_string();
        if outcome.skipped > 0 {
            let skipped = outcome.skipped as u64;
            text.push_str(words.outcome_join.as_str());
            text.push_str(&words.fonts_skipped.text(skipped, &format.integer(skipped)));
        }
        announce(ctx, text, Politeness::Polite);
    }
}

/// The faces of `snapshot` with a copy in the folder `path` or below it.
fn faces_in(snapshot: &Snapshot, path: &Path) -> Vec<FaceId> {
    snapshot
        .faces
        .iter()
        .filter(|face| snapshot.copies(face).iter().any(|copy| snapshot.files.get(copy.file as usize).is_some_and(|f| f.key.path.starts_with(path))))
        .map(|face| face.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use craft::font_catalog::Os;
    use craft_font_activation::ledger::{BACKUP, LEDGER};
    use craft_font_activation::lock::ActivationLock;
    use craft_font_activation::{Artifact, Fake, FileState, Ledger, LedgerFile, LedgerStore};
    use craft_font_library::Stamp;
    use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

    use craft_font_activation::Progress;

    use super::{Disabled, InstalledFonts, Setup, deactivate_recorded, left_from, record_dir_from, step_underway, take_over_record};
    use crate::library::flow_tests::temp_folder;
    use crate::prefs::DataPlace;

    #[test]
    fn many_fonts_in_few_files_show_that_they_go_on_without_counts_and_many_files_show_how_far() {
        let step = |activate, done, total| Progress { activate, done, total };
        for activate in [true, false] {
            let few_files = step_underway(step(activate, 0, 3), Some((activate, 12))).expect("12 fonts in 3 files go on");
            assert_eq!((few_files.activate, few_files.counts), (activate, None));
            assert!(step_underway(step(activate, 0, 3), Some((activate, 5))).is_none(), "5 fonts are too few");
            assert!(step_underway(step(activate, 0, 3), Some((!activate, 12))).is_none(), "the fonts asked for go the other way");
            let many_files = step_underway(step(activate, 4, 12), None).expect("12 files show how far it has come");
            assert_eq!(many_files.counts, Some((4, 12)));
        }
    }

    /// A ledger with the file at `path` active.
    fn ledger_of(path: &Path) -> Ledger {
        let file = LedgerFile {
            path: path.to_path_buf(),
            sha256: String::new(),
            stamp: Stamp { len: 0, modified: None, platform: [0; 4] },
            faces: Vec::new(),
            postscript: Vec::new(),
            state: FileState::Active,
            artifact: Artifact::Session { url: path.to_path_buf() },
            extra: Default::default(),
        };
        Ledger { files: vec![file], ..Ledger::default() }
    }

    /// Whether the next list names the file at `path` as installed; `None` when no list is due.
    fn lists(fonts: &mut InstalledFonts, roots: &[PathBuf], path: &Path) -> Option<bool> {
        fonts.changed(roots).map(|files| files.iter().any(|(listed, _)| listed == path))
    }

    /// The system lists the files that were active as it was scanned. One of them doesn't pass for
    /// an installed font once it is turned off, until the system lists it in a newer scan.
    #[test]
    fn a_font_turned_off_since_the_scan_is_not_listed_as_installed() {
        let (ledger, system) = (temp_folder("installed-off-ledger"), temp_folder("installed-off"));
        let file = system.0.join("Hack-Regular.ttf");
        std::fs::write(&file, HACK_REGULAR).expect("a font is written");
        // Turned off before the first list, or after it.
        for early in [true, false] {
            let store = LedgerStore::new(&ledger.0);
            store.save(&ledger_of(&file)).expect("the ledger is written");
            let mut fonts = Setup::with_installed(Box::new(Disabled), ledger.0.clone(), vec![file.clone()]).installed_fonts();
            fonts.catalog.rescan();
            if !early {
                assert_eq!(lists(&mut fonts, &[], &file), Some(false), "an active font is not an installed one");
            }
            store.save(&Ledger::default()).expect("the font is turned off");
            assert_eq!(lists(&mut fonts, &["added".into()], &file), Some(false), "turned off before the first list: {early}");

            std::fs::write(&file, UBUNTU_LIGHT).expect("the font is written again");
            fonts.catalog.rescan();
            assert_eq!(lists(&mut fonts, &["added".into()], &file), Some(true), "a newer scan lists it: {early}");
            std::fs::write(&file, HACK_REGULAR).expect("the font is written again");
        }
    }

    #[test]
    fn a_portable_copy_takes_over_its_old_record_once_and_never_an_installed_app_s() {
        let (old, new) = (temp_folder("record-old"), temp_folder("record-new"));
        let settings = old.0.join("config.toml");
        let (kept, own) = (ledger_of(Path::new("first.ttf")), ledger_of(Path::new("second.ttf")));
        let dir = new.0.join("activation");
        LedgerStore::new(&old.0).save(&kept).expect("the ledger is written");

        std::fs::write(&settings, "").expect("an installed app's settings");
        let place = |portable: bool| DataPlace::At {
            library: new.0.join("library"),
            cache: None,
            activation: Some(dir.clone()),
            portable: portable.then(|| new.0.clone()),
        };
        let take = |portable| record_dir_from(&place(portable), Some(&old.0), Some(&settings)).expect("nothing fails");
        assert_eq!(take(true).as_ref(), Some(&dir));
        assert!(!dir.exists(), "the record is the installed app's");

        std::fs::remove_file(&settings).expect("no installed app");
        take(false);
        assert!(!dir.exists(), "only a portable copy takes it over");
        take(true);
        let store = LedgerStore::new(&dir);
        assert_eq!(store.load().expect("the ledger reads").files, kept.files);

        store.save(&own).expect("the ledger is written");
        take(true);
        assert_eq!(store.load().expect("the ledger reads").files, own.files, "its own record stays");

        // Another portable copy finds the record taken over, so two records never change the same fonts.
        let other = new.0.join("other");
        let elsewhere =
            DataPlace::At { library: other.join("library"), cache: None, activation: Some(other.join("activation")), portable: Some(other.clone()) };
        record_dir_from(&elsewhere, Some(&old.0), Some(&settings)).expect("nothing fails");
        assert!(!other.join("activation").exists(), "the record is taken over once");
    }

    #[test]
    fn an_old_record_another_process_manages_is_not_taken_over() {
        let (old, new) = (temp_folder("record-locked-old"), temp_folder("record-locked-new"));
        let (settings, dir) = (old.0.join("config.toml"), new.0.join("activation"));
        LedgerStore::new(&old.0).save(&ledger_of(Path::new("first.ttf"))).expect("the ledger is written");
        let managing = ActivationLock::acquire(&old.0);
        assert!(managing.held());
        assert!(take_over_record(&old.0, &settings, &dir).is_err(), "it is managed elsewhere");
        assert!(!dir.exists());

        drop(managing);
        take_over_record(&old.0, &settings, &dir).expect("it is taken over once it is not");
        assert!(dir.join(LEDGER).exists());
    }

    #[test]
    fn a_portable_copy_says_which_fonts_it_leaves_on_an_installed_app_s_record() {
        let (old, new) = (temp_folder("record-left-old"), temp_folder("record-left-new"));
        let (settings, dir) = (old.0.join("config.toml"), new.0.join("activation"));
        let place = DataPlace::At { library: new.0.join("library"), cache: None, activation: Some(dir.clone()), portable: Some(new.0.clone()) };
        let left = || left_from(&place, Some(&old.0), Some(&settings));
        LedgerStore::new(&old.0).save(&ledger_of(Path::new("first.ttf"))).expect("the ledger is written");
        assert_eq!(left(), None, "no installed app, so the record is taken over");

        std::fs::write(&settings, "").expect("an installed app's settings");
        assert_eq!(left().as_deref(), Some(old.0.as_path()));

        std::fs::create_dir_all(&dir).expect("the copy's own record");
        LedgerStore::new(&dir).save(&ledger_of(Path::new("first.ttf"))).expect("the ledger is written");
        assert_eq!(left(), None, "the copy has these fonts on its own record");
    }

    #[test]
    fn deactivating_everything_reaches_the_fonts_on_an_old_record_and_fails_when_it_cannot_be_read() {
        let (old, new) = (temp_folder("record-off-old"), temp_folder("record-off-new"));
        let place =
            DataPlace::At { library: new.0.join("library"), cache: None, activation: Some(new.0.join("activation")), portable: Some(new.0.clone()) };
        let font = Path::new("first.ttf");
        let os = Fake::with_registered([Artifact::Session { url: font.to_path_buf() }]);
        let settings = old.0.join("config.toml");
        let deactivate = || deactivate_recorded(record_dir_from(&place, Some(&old.0), Some(&settings)), &os);
        assert_eq!(deactivate(), Ok(None), "there is no record yet");

        // A folder in the record's place can't be read as a file.
        std::fs::create_dir(old.0.join(LEDGER)).expect("a folder is made");
        assert!(deactivate().is_err(), "the fonts are still active, and it says so");
        assert_eq!(os.registered().len(), 1);

        std::fs::remove_dir(old.0.join(LEDGER)).expect("the folder goes");
        LedgerStore::new(&old.0).save(&ledger_of(font)).expect("the ledger is written");
        assert_eq!(deactivate(), Ok(Some(1)));
        assert!(os.registered().is_empty(), "the font is off");
    }

    #[test]
    fn only_a_missing_record_folder_means_no_fonts_are_active() {
        let folder = temp_folder("record-kind");
        let os = Fake::with_registered([Artifact::Session { url: PathBuf::from("first.ttf") }]);
        assert_eq!(deactivate_recorded(Ok(Some(folder.0.join("missing"))), &os), Ok(None));
        let file = folder.0.join("file");
        std::fs::write(&file, "").expect("a file is written");
        assert!(deactivate_recorded(Ok(Some(file)), &os).is_err(), "a file is no record folder, and the fonts may be active");
        assert_eq!(deactivate_recorded(Ok(None), &os), Ok(None));
        assert_eq!(os.registered().len(), 1);
    }

    #[test]
    fn an_old_record_that_cannot_be_copied_is_taken_over_the_next_time_with_its_backup() {
        let (old, new) = (temp_folder("record-cut-old"), temp_folder("record-cut-new"));
        let (settings, dir) = (old.0.join("config.toml"), new.0.join("computer").join("user"));
        std::fs::write(old.0.join(BACKUP), "the backup").expect("a backup is written");
        // A folder in the record's place can't be read as a file.
        std::fs::create_dir(old.0.join(LEDGER)).expect("a folder is made");
        assert!(take_over_record(&old.0, &settings, &dir).is_err());
        assert!(!dir.exists(), "nothing says it was taken over");
        assert_eq!(std::fs::read_dir(new.0.join("computer")).expect("a folder").count(), 0, "nothing is left of the copy");

        std::fs::remove_dir(old.0.join(LEDGER)).expect("the folder goes");
        std::fs::write(old.0.join(LEDGER), "damaged").expect("a record is written");
        take_over_record(&old.0, &settings, &dir).expect("it is taken over");
        for name in [LEDGER, BACKUP] {
            assert_eq!(std::fs::read(dir.join(name)).ok(), std::fs::read(old.0.join(name)).ok(), "{name}");
        }
    }

    /// The system may spell the path of an active file in another way than the ledger.
    #[test]
    fn an_active_font_is_not_listed_as_installed_however_the_system_spells_its_path() {
        let (ledger, system) = (temp_folder("installed-spelled-ledger"), temp_folder("installed-spelled"));
        let file = system.0.join("Hack-Regular.ttf");
        std::fs::write(&file, HACK_REGULAR).expect("a font is written");
        let shouted = PathBuf::from(file.to_string_lossy().to_uppercase());
        for (os, spelled, installed) in [(Os::Windows, shouted.clone(), false), (Os::Unix, shouted, true)] {
            LedgerStore::new(&ledger.0).save(&ledger_of(&spelled)).expect("the ledger is written");
            let mut setup = Setup::with_installed(Box::new(Disabled), ledger.0.clone(), vec![file.clone()]);
            setup.places.os = os;
            let mut fonts = setup.installed_fonts();
            fonts.catalog.rescan();
            assert_eq!(lists(&mut fonts, &[], &file), Some(installed), "{os:?}");
        }
    }

    /// A library folder that is a link: the system lists the file the link leads to.
    #[cfg(unix)]
    #[test]
    fn an_active_font_in_a_linked_folder_is_not_listed_as_installed() {
        let (ledger, system) = (temp_folder("installed-linked-ledger"), temp_folder("installed-linked"));
        let real = system.0.canonicalize().expect("the folder is there").join("Real");
        std::fs::create_dir_all(&real).expect("the folder is made");
        let (file, link) = (real.join("Hack-Regular.ttf"), system.0.join("Link"));
        std::fs::write(&file, HACK_REGULAR).expect("a font is written");
        std::os::unix::fs::symlink(&real, &link).expect("the link is made");
        LedgerStore::new(&ledger.0).save(&ledger_of(&link.join("Hack-Regular.ttf"))).expect("the ledger is written");
        let mut fonts = Setup::with_installed(Box::new(Disabled), ledger.0.clone(), vec![file.clone()]).installed_fonts();
        fonts.catalog.rescan();
        assert_eq!(lists(&mut fonts, &[], &file), Some(false));
    }

    /// The list is made again once a ledger that could not be read is restored.
    #[test]
    fn an_active_font_is_not_listed_as_installed_once_the_ledger_is_restored() {
        let (ledger, system) = (temp_folder("installed-restored-ledger"), temp_folder("installed-restored"));
        let file = system.0.join("Hack-Regular.ttf");
        std::fs::write(&file, HACK_REGULAR).expect("a font is written");
        let store = LedgerStore::new(&ledger.0);
        store.save(&ledger_of(&file)).expect("the ledger is written");
        std::fs::rename(ledger.0.join(LEDGER), ledger.0.join(BACKUP)).expect("the ledger becomes the backup");
        std::fs::write(ledger.0.join(LEDGER), b"{").expect("the ledger is damaged");
        let mut fonts = Setup::with_installed(Box::new(Disabled), ledger.0.clone(), vec![file.clone()]).installed_fonts();
        fonts.catalog.rescan();
        assert_eq!(lists(&mut fonts, &[], &file), Some(true), "nothing tells whose font it is");
        assert_eq!(lists(&mut fonts, &[], &file), None, "nothing moved");
        store.restore_backup().expect("the backup is good");
        assert_eq!(lists(&mut fonts, &[], &file), Some(false));
        assert_eq!(lists(&mut fonts, &[], &file), None, "nothing moved");
    }

    #[test]
    fn the_installed_list_goes_out_first_even_empty_and_again_once_a_file_changes_in_place() {
        let (ledger, system) = (temp_folder("installed-list-ledger"), temp_folder("installed-list-system"));
        let mut none = Setup::with_installed(Box::new(Disabled), ledger.0.clone(), Vec::new()).installed_fonts();
        none.catalog.rescan();
        assert_eq!(none.changed(&[]), Some(Vec::new()), "an empty first list clears the cached one");

        let file = system.0.join("Installed.ttf");
        std::fs::write(&file, HACK_REGULAR).expect("an installed font is written");
        let mut fonts = Setup::with_installed(Box::new(Disabled), ledger.0.clone(), vec![file.clone()]).installed_fonts();
        fonts.catalog.rescan();
        let first = fonts.changed(&[]).expect("the first list goes out");
        assert!(first.iter().any(|(path, _)| *path == file), "the list holds the installed file: {first:?}");
        assert_eq!(fonts.changed(&[]), None, "nothing moved, nothing goes out");

        std::fs::write(&file, UBUNTU_LIGHT).expect("the installed font is rewritten in place");
        fonts.catalog.rescan();
        assert_eq!(fonts.changed(&[]), Some(first), "the same list goes out again, so the file is read again");
    }
}
