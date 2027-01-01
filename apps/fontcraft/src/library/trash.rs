//! Moving library fonts to the system's Trash or Recycle Bin, and putting them back. Nothing is
//! deleted for good: a file the system can't recycle stays where it is and is reported. Of the
//! families asked about, in a folder's view only the files in that folder move, in any other view
//! every copy in the library, hidden ones included. A file asked for by name moves alone, in any
//! view.
//!
//! A file the system may be using never moves ([`Library::file_in_use`]): not one installed in the
//! system, even in a library folder, nor any while activation can't tell which files are
//! registered. Fonts active from a file that moves are deactivated first, so the system lets go of
//! it and the activation ledger forgets it; a font active from a copy that stays, or on its way to
//! one, is left so. From the user's answer until the move ends, activation registers none of its
//! files ([`Request::Leaving`]), and each is looked up again right before it moves: one that is no
//! longer the file the prompt asked about stays.
//!
//! The fonts to deactivate are on the [`record`] first. However the move ends, those whose file it
//! left in place are activated again ([`turn_on`]), in this session or, when the app closed or died
//! before that, in the next one that can change activation. So are the fonts that a deletion in
//! Settings › Duplicates turned off, and, after a move of a file asked for by name, those another
//! copy keeps, from that copy ([`hold_by_copies`]).
//!
//! Each file is on the [`record`] before it moves and as it has moved, so Undo can move it back to
//! its folder, in this session or a later one, for as long as the trash holds it.

mod record;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use craft::egui::{Context, Ui};
use craft::i18n::Format;
use craft::theme::variant::Tone;
use craft::ui::contract::{Politeness, Show as _, announce};
use craft::ui::dialog::{DialogHost, PromptAnswer, PromptChoice, StandardPrompt};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::runtime::env::{Env, Label};
use craft_font_activation::{ActivationState, FaceState, Request};
use craft_font_library::{FaceCopy, FaceId, Family, FamilyKey, FileEntry, Snapshot, Stamp};
use serde::Deserialize;

use super::activation::{Activation, Change, Target, changeable};
use super::copies::active_from;
use super::duplicates::{damaged, place, trail, unchanged};
use super::{Action, Library};
use crate::words::LibraryWords;
use record::{Log, Record, Taken};

/// A file moved to the trash, and where it went.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Trashed {
    /// Where the file was.
    pub from: PathBuf,
    /// Where the file is in the trash.
    pub at: PathBuf,
    /// The system's note about the file in the trash, removed when the file comes back.
    #[serde(default)]
    pub info: Option<PathBuf>,
}

/// A file the trash holds.
#[derive(Clone, Debug)]
pub struct Held {
    pub at: PathBuf,
    /// The system's note about it.
    pub info: Option<PathBuf>,
    /// Where it was, when the trash keeps that.
    pub from: Option<PathBuf>,
}

/// Moves files to the system's trash. The library holds one so tests can stand in for the real
/// trash.
pub trait Trasher: Send + Sync {
    /// Moves each of `paths` to the trash, in order: where each went (`None` when the system
    /// doesn't say), or the system's message when it stays where it is.
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>>;

    /// How many files to hand over at a time. Where each went is on the record after each time.
    fn at_once(&self) -> usize {
        1
    }

    /// The files the trash holds, as far as this app may look: for a move that ended before it said
    /// where a file went.
    fn held(&self) -> Vec<Held> {
        Vec::new()
    }
}

/// The trash as a look at the record needs it, listed at most once and only when something asks:
/// listing a full trash takes a while.
struct Listing<'t> {
    trasher: Option<&'t dyn Trasher>,
    held: OnceCell<Vec<Held>>,
}

impl<'t> Listing<'t> {
    fn new(trasher: &'t dyn Trasher) -> Listing<'t> {
        Listing { trasher: Some(trasher), held: OnceCell::new() }
    }

    /// For a look that has no time to list the trash.
    fn unlisted() -> Listing<'static> {
        Listing { trasher: None, held: OnceCell::new() }
    }

    /// Whether the trash is listed when something asks.
    fn lists(&self) -> bool {
        self.trasher.is_some()
    }

    fn held(&self) -> &[Held] {
        self.held.get_or_init(|| self.trasher.map(|trasher| trasher.held()).unwrap_or_default())
    }

    /// The files that may be the one that was at `from`: those the trash says were, or those named
    /// after it where the trash doesn't say.
    fn of(&self, from: &Path) -> Vec<&Held> {
        let paths = [plain(from), plain(&resolved(from))];
        let may_be = |held: &&Held| match &held.from {
            Some(original) => paths.contains(&plain(original)),
            None => named_after(&held.at, from),
        };
        self.held().iter().filter(may_be).collect()
    }

    /// Whether the file the trash holds where `file` went may be that one.
    fn holds(&self, file: &Trashed) -> bool {
        let listed = self.held().iter().any(|held| held.at == file.at);
        if listed { self.of(&file.from).iter().any(|held| held.at == file.at) } else { named_after(&file.at, &file.from) }
    }
}

/// Whether the file `at` in the trash has the name of `from`, perhaps with something after it: a
/// file there keeps its name, with a time or a number after it when the name was taken.
fn named_after(at: &Path, from: &Path) -> bool {
    let (Some(name), Some(stem)) = (at.file_name(), from.file_stem()) else { return false };
    name.as_encoded_bytes().starts_with(stem.as_encoded_bytes())
}

/// The system's Trash or Recycle Bin.
pub struct SystemTrash;

/// On macOS the file manager's own call moves the file and says where it went.
#[cfg(target_os = "macos")]
impl Trasher for SystemTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>> {
        let one = |from: &PathBuf| craft_font_os_macos_shim::trash_file(from).map(|at| Trashed { from: from.clone(), at, info: None });
        paths.iter().map(|from| one(from).map(Some).map_err(|e| e.to_string())).collect()
    }

    /// The files in the user's Trash folder, which this app may read with Full Disk Access.
    fn held(&self) -> Vec<Held> {
        let entries = std::env::home_dir().and_then(|home| std::fs::read_dir(home.join(".Trash")).ok());
        entries.into_iter().flatten().flatten().map(|entry| Held { at: entry.path(), info: None, from: None }).collect()
    }
}

/// Elsewhere the trash is listed before and after the move: its new items are the moved files.
/// Listing a full trash takes a while, so many files share it.
#[cfg(not(target_os = "macos"))]
impl Trasher for SystemTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>> {
        let listed = || ::trash::os_limited::list().inspect_err(|e| log::warn!("listing the trash: {e}")).ok();
        let before: Option<HashSet<std::ffi::OsString>> = listed().map(|items| items.into_iter().map(|item| item.id).collect());
        // The trash records the path with its folder resolved, as it was before the move.
        let resolved: Vec<PathBuf> = paths.iter().map(|path| resolved(path)).collect();
        let context = ::trash::TrashContext::new();
        let done: Vec<Result<(), String>> = paths.iter().map(|path| context.delete(path).map_err(|e| e.to_string())).collect();
        let mut new = match before {
            Some(before) if done.iter().any(Result::is_ok) => {
                listed().unwrap_or_default().into_iter().filter(|item| !before.contains(&item.id)).collect()
            }
            _ => Vec::new(),
        };
        let mut found = |from: &PathBuf, resolved: &Path| {
            let index = new.iter().position(|item| {
                let original = plain(&item.original_path());
                original == plain(from) || original == plain(resolved)
            })?;
            let item = new.swap_remove(index);
            let (at, info) = in_trash(Path::new(&item.id));
            at.exists().then(|| Trashed { from: from.clone(), at, info })
        };
        paths.iter().zip(&resolved).zip(done).map(|((from, resolved), done)| done.map(|()| found(from, resolved))).collect()
    }

    fn at_once(&self) -> usize {
        64
    }

    fn held(&self) -> Vec<Held> {
        let items = ::trash::os_limited::list().inspect_err(|e| log::warn!("listing the trash: {e}")).unwrap_or_default();
        let held = |item: ::trash::TrashItem| {
            let (at, info) = in_trash(Path::new(&item.id));
            Held { at, info, from: Some(item.original_path()) }
        };
        items.into_iter().map(held).collect()
    }
}

/// `path` with its folder resolved, as the trash records it.
fn resolved(path: &Path) -> PathBuf {
    match (path.parent().and_then(|folder| folder.canonicalize().ok()), path.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => path.to_path_buf(),
    }
}

/// `path` as text to compare: without Windows' long-path prefix, and on Windows in lower case.
fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) { text.to_lowercase() } else { text.to_owned() }
}

/// The file in the Recycle Bin of the item `id` (the file's own path, `$R…`) and its note (the
/// `$I…` file beside it).
#[cfg(windows)]
fn in_trash(id: &Path) -> (PathBuf, Option<PathBuf>) {
    let info =
        id.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix("$R")).map(|rest| id.with_file_name(format!("$I{rest}")));
    (id.to_path_buf(), info)
}

/// The file in the freedesktop trash of the item `id` (its `info/<name>.trashinfo` note): the
/// trash's `files/<name>`, and the note.
#[cfg(all(not(windows), not(target_os = "macos")))]
fn in_trash(id: &Path) -> (PathBuf, Option<PathBuf>) {
    let at = match (id.parent().and_then(Path::parent), id.file_stem()) {
        (Some(trash), Some(name)) => trash.join("files").join(name),
        _ => PathBuf::new(),
    };
    (at, Some(id.to_path_buf()))
}

/// What a Move to Trash moves: each library file, with the faces in it as the prompt opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    files: Vec<(PathBuf, Vec<FaceId>)>,
    /// The files as they were then, or as the library had read them when they were asked for by name.
    stamps: BTreeMap<PathBuf, Stamp>,
}

impl Plan {
    fn paths(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|(path, _)| path.as_path())
    }

    fn moves(&self, path: &Path) -> bool {
        self.paths().any(|moving| moving == path)
    }

    /// The files the system can't let go of: each is registered with a wanted face that a
    /// registered file that stays holds too, and that one would have to go with it.
    fn stuck(&self, state: &ActivationState) -> HashSet<&Path> {
        let moving: HashSet<&Path> = self.paths().collect();
        let mut stuck: HashSet<&Path> = HashSet::new();
        // A stuck file stays, which may make others stuck.
        loop {
            let goes = |path: &Path| moving.contains(path) && !stuck.contains(path);
            let kept: HashSet<FaceId> =
                state.registered().iter().filter(|(path, _)| !goes(path)).flat_map(|(_, faces)| faces.iter().copied()).collect();
            let held =
                |path: &Path| state.registered().get(path).is_some_and(|faces| faces.iter().any(|face| kept.contains(face) && wants(state, *face)));
            let more: Vec<&Path> = self.paths().filter(|path| goes(path) && held(path)).collect();
            if more.is_empty() {
                return stuck;
            }
            stuck.extend(more);
        }
    }

    /// The faces to deactivate so that the system lets go of these files and none of them is
    /// registered later: those wanted from one of them, not those wanted from a file that stays
    /// nor those in a [`Plan::stuck`] file.
    fn held_faces(&self, state: &ActivationState, snapshot: &Snapshot) -> BTreeSet<FaceId> {
        let stuck = self.stuck(state);
        // A face with no file yet would be registered from the copy the library lists first.
        let first = |face: FaceId| snapshot.face(face).and_then(|face| snapshot.preferred(face)).map(|(file, _)| file.key.path.as_path());
        let mut held = BTreeSet::new();
        for (path, faces) in self.files.iter().filter(|(path, _)| !stuck.contains(path.as_path())) {
            if let Some(registered) = state.registered().get(path) {
                held.extend(registered.iter().copied().filter(|face| wants(state, *face)));
            } else {
                let from_here = |face: &FaceId| match state.file(*face) {
                    Some(file) => file == path,
                    None => wanted(state.face(*face)) && first(*face) == Some(path.as_path()),
                };
                held.extend(faces.iter().copied().filter(from_here));
            }
        }
        held
    }

    /// Those of `held` the user wants on, by each of these files that holds them, or by the file they
    /// are on from when none does: a move that leaves the file in place turns them on again.
    fn turned_off(&self, state: &ActivationState, held: &BTreeSet<FaceId>) -> BTreeMap<PathBuf, BTreeSet<FaceId>> {
        let on: BTreeSet<FaceId> = held.iter().copied().filter(|&face| is_on(state, face)).collect();
        let mut off: BTreeMap<PathBuf, BTreeSet<FaceId>> = BTreeMap::new();
        for (path, faces) in &self.files {
            let registered = state.registered().get(path).into_iter().flatten();
            let here: BTreeSet<FaceId> = faces.iter().chain(registered).copied().filter(|face| on.contains(face)).collect();
            if !here.is_empty() {
                off.insert(path.clone(), here);
            }
        }
        let covered: BTreeSet<FaceId> = off.values().flatten().copied().collect();
        for &face in on.difference(&covered) {
            if let Some(file) = state.file(face) {
                off.entry(file.to_path_buf()).or_default().insert(face);
            }
        }
        off
    }

    /// Those of `held` that are active or about to be. The others are wanted, but a check or the
    /// system refused them or their file is out of reach.
    fn active(&self, state: &ActivationState, held: &BTreeSet<FaceId>) -> BTreeSet<FaceId> {
        let registered: HashSet<FaceId> = self.paths().filter_map(|path| state.registered().get(path)).flatten().copied().collect();
        held.iter().copied().filter(|face| registered.contains(face) || *state.face(*face) == FaceState::Pending).collect()
    }
}

/// What a Move to Trash finds of the families or the files it is asked for.
#[derive(Default)]
struct Found {
    plan: Plan,
    /// The names of the families asked about that lose a file.
    families: Vec<Arc<str>>,
    /// They have installed copies outside the library's folders, which stay.
    installed: bool,
    /// How many of their files in the library's folders are installed in the system, and stay.
    installed_here: usize,
    /// How many of their files are [`Plan::stuck`], and stay.
    stuck: usize,
    /// Their files in library folders that can't be reached, which stay, as do the fonts in them.
    away: Vec<PathBuf>,
    /// How many of their files are on their way to the trash with an earlier move.
    moving: usize,
    /// They have files outside the folder shown, which stay.
    elsewhere: bool,
    /// The files hold fonts of other families too.
    others: bool,
    /// Files asked for by name hold a font that no file which stays has.
    last: bool,
}

/// What the user asked to move to the trash.
pub(super) enum Subject {
    /// The files of these families, in the folder shown while one is.
    Families(Vec<FamilyKey>),
    /// These very files.
    Files(Vec<PathBuf>),
}

/// The tag of the Move to Trash prompt.
struct TrashFiles {
    plan: Plan,
    subject: Subject,
    /// The active fonts it says are turned off.
    counted: BTreeSet<FaceId>,
    /// It says that a font's last copy goes ([`Found::last`]).
    last: bool,
}

/// What a move to the trash has to report: each file with the reason it stayed.
type Stayed = Vec<(PathBuf, String)>;

/// The record of a move that waits or is under way: the move's thread writes what it did, and the
/// window which fonts are to stay off.
type SharedLog = Arc<Mutex<Log>>;

fn locked(log: &Mutex<Log>) -> MutexGuard<'_, Log> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A move the user confirmed.
struct Confirmed {
    plan: Plan,
    log: SharedLog,
}

/// The move under way.
struct Moving {
    /// How many files moved, and each that stayed.
    done: Receiver<(usize, Stayed)>,
    confirmed: Confirmed,
    /// The files that stayed before it started.
    stayed: Stayed,
}

/// The last move, for its notice.
struct Done {
    /// How many files moved.
    moved: usize,
    /// How many of them Undo can put back.
    back: usize,
    /// The move on the record.
    name: Option<String>,
    /// Why the record lacks it, when it does.
    unsaved: Option<String>,
}

/// The name of version 0.1.0's record file in the library's data folder, whose moves join the
/// [`record`] beside it.
pub(super) const RECORD_FILE: &str = "trash-record.v1.json";

/// Why a file was not put back.
#[derive(Debug, PartialEq, Eq)]
enum NotBack {
    /// It is no longer in the trash, or this app can't reach it there.
    Gone,
    /// Its folder is gone with the library folder or the volume it is in.
    Away,
    /// The system's message.
    Failed(String),
}

/// The changes Undo makes to files, one at a time. Each happens whole or not at all, except a copy.
trait Steps {
    /// Gives the file `at` the name `to` too, unless a file has it.
    fn link(&self, at: &Path, to: &Path) -> io::Result<()>;
    /// Makes an empty file at `to`, unless there is one.
    fn create(&self, to: &Path) -> io::Result<()>;
    /// Copies the file `at` to the new file `to`, down to the disk.
    fn copy(&self, at: &Path, to: &Path) -> io::Result<()>;
    /// Moves the file `at` to `to` in place of the file there.
    fn rename(&self, at: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, at: &Path) -> io::Result<()>;
}

/// The computer's own files.
struct Disk;

impl Steps for Disk {
    fn link(&self, at: &Path, to: &Path) -> io::Result<()> {
        std::fs::hard_link(at, to)
    }

    fn create(&self, to: &Path) -> io::Result<()> {
        OpenOptions::new().write(true).create_new(true).open(to).map(drop)
    }

    fn copy(&self, at: &Path, to: &Path) -> io::Result<()> {
        let mut from = File::open(at)?;
        let meta = from.metadata()?;
        let mut file = OpenOptions::new().write(true).create_new(true).open(to)?;
        io::copy(&mut from, &mut file)?;
        // Not every file system keeps them.
        let kept = meta.modified().and_then(|time| file.set_modified(time)).and_then(|()| file.set_permissions(meta.permissions()));
        if let Err(e) = kept {
            log::debug!("the time and permissions of {}: {e}", to.display());
        }
        file.sync_all()
    }

    fn rename(&self, at: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(at, to)
    }

    fn remove(&self, at: &Path) -> io::Result<()> {
        std::fs::remove_file(at)
    }
}

/// Moves the file of `entry` out of the trash into its old folder, which is there, under its old
/// name or, when that is taken, the first free numbered form of it: where it went. From another
/// volume it is copied to `aside` first, so its name never holds part of it. Cut short at any
/// point, the trash still holds the file, or its folder does, or both do and [`finish_undo`] tells.
fn put_back(disk: &dyn Steps, entry: &Trashed, aside: &Path) -> Result<PathBuf, NotBack> {
    let to = match to_free_name(disk, &entry.at, &entry.from) {
        Err(e) if e.kind() == ErrorKind::CrossesDevices => across(disk, &entry.at, &entry.from, aside),
        moved => moved,
    };
    let to = to.map_err(|e| NotBack::Failed(e.to_string()))?;
    remove_note(entry);
    Ok(to)
}

/// Moves the file `at` to the first free name `to` gives on another volume, by a copy at `aside`.
fn across(disk: &dyn Steps, at: &Path, to: &Path, aside: &Path) -> io::Result<PathBuf> {
    if there(aside) {
        disk.remove(aside)?;
    }
    let moved = disk.copy(at, aside).and_then(|()| to_free_name(disk, aside, to));
    match &moved {
        Ok(to) => {
            flush_folder(to);
            remove_moved(disk, at);
        }
        Err(_) if there(aside) => remove_moved(disk, aside),
        Err(_) => {}
    }
    moved
}

/// Finishes an Undo of `file` that was cut short, or takes back what it began: `aside` is its copy
/// under way and `to` the name that was free for the file as it started. Returns whether the file
/// is out of the trash; `None` while the trash doesn't show.
///
/// The file went to `to`, or to a name after it when another file took that one first. A name before
/// it was taken as the Undo ran, and may be free since.
fn finish_undo(file: &Trashed, aside: &Path, to: &Path) -> Option<bool> {
    if there(aside) {
        remove_moved(&Disk, aside);
    }
    match std::fs::symlink_metadata(&file.at) {
        Ok(_) => {}
        // The file left the trash last.
        Err(e) if e.kind() == ErrorKind::NotFound && file.at.parent().is_some_and(Path::is_dir) => {
            remove_note(file);
            return Some(true);
        }
        Err(_) => return None,
    }
    let mut reached = false;
    let tried = names(&file.from).take(MOST_NAMES).take_while(|name| {
        let before = !reached;
        reached |= name == to;
        before || there(name)
    });
    if let Some(back) = tried.filter(|name| there(name)).find(|name| same_file(&file.at, name)) {
        flush_folder(&back);
        remove_moved(&Disk, &file.at);
        remove_note(file);
        return Some(true);
    }
    // The name was taken with an empty file, and the font never came.
    if std::fs::symlink_metadata(to).is_ok_and(|meta| meta.is_file() && meta.len() == 0) {
        remove_moved(&Disk, to);
    }
    Some(false)
}

/// The most names an Undo that was cut short is looked for under.
const MOST_NAMES: usize = 10_000;

/// `to`, then the numbered forms of it, with " 2", " 3"… after its stem.
fn names(to: &Path) -> impl Iterator<Item = PathBuf> {
    let numbered = move |n: u32| {
        let mut name = to.file_stem().unwrap_or_default().to_os_string();
        name.push(format!(" {n}"));
        if let Some(extension) = to.extension() {
            name.push(".");
            name.push(extension);
        }
        to.with_file_name(name)
    };
    std::iter::once(to.to_path_buf()).chain((2..u32::MAX).map(numbered))
}

/// The first of [`names`] no file has.
fn free_name(to: &Path) -> PathBuf {
    names(to).find(|name| !there(name)).unwrap_or_else(|| to.to_path_buf())
}

/// The number of the volume the file or folder at `path` is on, where the system tells.
#[cfg(unix)]
fn volume(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;

    std::fs::metadata(path).ok().map(|meta| meta.dev())
}

/// The number of the volume the file or folder at `path` is on, where the system tells.
#[cfg(not(unix))]
fn volume(_: &Path) -> Option<u64> {
    None
}

/// The folder the volume of the file at `path` is mounted on, unless it is the system's own. Without
/// the volume the folder may still be there, and what is written in it is hidden once it is back.
fn mount_of(path: &Path) -> Option<PathBuf> {
    let folder = path.parent()?.canonicalize().ok()?;
    let here = volume(&folder)?;
    let mount = folder.ancestors().take_while(|at| volume(at) == Some(here)).last()?;
    mount.parent().is_some().then(|| mount.to_path_buf())
}

/// Whether a volume is mounted on the folder `mount`, which [`mount_of`] gave.
fn mounted(mount: &Path) -> bool {
    volume(mount).is_some_and(|here| mount.parent().and_then(volume) != Some(here))
}

/// Whether there is a file at `path`, or a link, wherever it leads.
fn there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Moves the file `at` to the first of [`names`] that is free on its own volume: where it went. A
/// name that holds the same file already is where it went, and `at` is removed. A rename replaces
/// the file in its way, even one that came after a look at the name. A hard link and a new file
/// never do, so one of them takes the name first.
fn to_free_name(disk: &dyn Steps, at: &Path, to: &Path) -> io::Result<PathBuf> {
    to_name(disk, at, to, true)
}

/// Moves the file `at` to `to` or, when another file has that name, even one with the same bytes, to
/// the first free numbered form of it on the same volume: where it went. It never takes the place
/// of a file.
pub(super) fn place_new(at: &Path, to: &Path) -> io::Result<PathBuf> {
    to_name(&Disk, at, to, false)
}

/// [`to_free_name`] when `once`, else [`place_new`].
fn to_name(disk: &dyn Steps, at: &Path, to: &Path, once: bool) -> io::Result<PathBuf> {
    for name in names(to) {
        let created = match disk.link(at, &name) {
            Ok(()) => {
                remove_moved(disk, at);
                return Ok(name);
            }
            Err(e) if e.kind() == ErrorKind::CrossesDevices => return Err(e),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(e),
            // A volume without hard links.
            Err(_) => disk.create(&name),
        };
        match created {
            // The name holds an empty file of ours, which the file may replace.
            Ok(()) => {
                return match disk.rename(at, &name) {
                    Ok(()) => Ok(name),
                    Err(e) => {
                        remove_moved(disk, &name);
                        Err(e)
                    }
                };
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if once && same_file(at, &name) {
                    flush_folder(&name);
                    remove_moved(disk, at);
                    return Ok(name);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// Whether two looks at a path found one file, unchanged. What only marks a change of the file's
/// links or permissions doesn't count.
pub(super) fn unreplaced(a: Stamp, b: Stamp) -> bool {
    // The volume and the file's number on it, or on Windows its times.
    let identity = |stamp: Stamp| stamp.platform.into_iter().take(2);
    a.len == b.len && a.modified == b.modified && identity(a).eq(identity(b))
}

/// Whether `a` and `b` hold the same bytes, or are links to the same place.
fn same_file(a: &Path, b: &Path) -> bool {
    let same = || -> io::Result<bool> {
        let (meta_a, meta_b) = (std::fs::symlink_metadata(a)?, std::fs::symlink_metadata(b)?);
        if meta_a.is_symlink() && meta_b.is_symlink() {
            return Ok(std::fs::read_link(a)? == std::fs::read_link(b)?);
        }
        if !meta_a.is_file() || !meta_b.is_file() || meta_a.len() != meta_b.len() {
            return Ok(false);
        }
        let (mut a, mut b) = (File::open(a)?, File::open(b)?);
        let (mut part_a, mut part_b) = (Vec::new(), Vec::new());
        loop {
            part_a.clear();
            part_b.clear();
            a.by_ref().take(SAME_PART).read_to_end(&mut part_a)?;
            b.by_ref().take(SAME_PART).read_to_end(&mut part_b)?;
            if part_a != part_b {
                return Ok(false);
            }
            if part_a.is_empty() {
                return Ok(true);
            }
        }
    };
    same().unwrap_or_else(|e| {
        log::warn!("comparing {} with {}: {e}", a.display(), b.display());
        false
    })
}

/// How many bytes [`same_file`] compares at a time.
const SAME_PART: u64 = 1 << 20;

/// Writes the name of the file `at` down to the disk, where the system can, before its only other
/// copy goes.
fn flush_folder(at: &Path) {
    if let Some(Err(e)) = at.parent().map(|folder| File::open(folder).and_then(|folder| folder.sync_all())) {
        log::debug!("flushing the folder of {}: {e}", at.display());
    }
}

/// Removes the file `at`, which is in its new place too or was never needed.
fn remove_moved(disk: &dyn Steps, at: &Path) {
    if let Err(e) = disk.remove(at) {
        log::warn!("removing {} after moving it: {e}", at.display());
    }
}

/// Removes the trash's note about `entry`, whose file is back.
fn remove_note(entry: &Trashed) {
    if let Some(info) = &entry.info
        && let Err(e) = std::fs::remove_file(info)
        && e.kind() != ErrorKind::NotFound
    {
        log::warn!("removing the trash's note {}: {e}", info.display());
    }
}

/// The files on their way to the trash, and the moves Undo can take back.
pub(super) struct State {
    trasher: Arc<dyn Trasher>,
    /// The moves confirmed and not started, the first one first: their fonts are being deactivated,
    /// or another move is under way.
    waiting: VecDeque<Confirmed>,
    moving: Option<Moving>,
    record: Record,
    /// The record of the fonts turned off for the deletion under way in Settings › Duplicates.
    deletion: Option<Log>,
    /// The fonts activation was asked to turn on again after a move, until it is done with them.
    turning_on: BTreeSet<FaceId>,
    /// Those of them that stayed off as the change could not be saved, which stay on the record: they
    /// are tried again as the window gets the focus, and in the next session.
    unsaved: BTreeSet<FaceId>,
    /// The record may lack what another window did: that one ran activation, or has a move open.
    stale: bool,
    /// When the record was last read again for that.
    read_at: Option<Instant>,
    /// The last move, until its notice is closed.
    done: Option<Done>,
    /// The move whose notice's Undo was pressed.
    asked: Option<String>,
}

impl State {
    pub(super) fn new(trasher: Arc<dyn Trasher>) -> State {
        State {
            trasher,
            waiting: VecDeque::new(),
            moving: None,
            record: Record::default(),
            deletion: None,
            turning_on: BTreeSet::new(),
            unsaved: BTreeSet::new(),
            stale: false,
            read_at: None,
            done: None,
            asked: None,
        }
    }

    /// Keeps the record of the moves in a folder beside `file`, version 0.1.0's record, read from
    /// both now.
    pub(super) fn keep_record(&mut self, file: PathBuf) {
        self.record = Record::open(&file, &Listing::new(self.trasher.as_ref()));
    }

    /// Reads the record again for what other windows moved and put back, and has the fonts tried again
    /// that could not be turned on. It doesn't list the trash.
    pub(super) fn look_again(&mut self) {
        self.unsaved.clear();
        self.read_again();
    }

    fn read_again(&mut self) {
        self.read_at = Some(Instant::now());
        self.stale = false;
        if self.record.folder().is_some() {
            self.stale = !self.record.read(&Listing::unlisted());
            self.forget_taken_back();
        }
    }

    /// Takes Undo off the last move's notice once nothing of the move is left to put back.
    fn forget_taken_back(&mut self) {
        if let Some(done) = &mut self.done
            && done.name.as_deref().is_some_and(|name| !self.record.holds(name))
        {
            done.back = 0;
        }
    }

    /// The moves that wait and the one under way.
    fn confirmed(&self) -> impl Iterator<Item = &Confirmed> {
        self.waiting.iter().chain(self.moving.iter().map(|moving| &moving.confirmed))
    }

    /// What they move.
    fn plans(&self) -> impl Iterator<Item = &Plan> {
        self.confirmed().map(|confirmed| &confirmed.plan)
    }

    /// Leaves the fonts `off` names off when a move or a deletion ends that turned them off: the user
    /// turned them off since.
    pub(super) fn call_off(&mut self, off: impl Fn(FaceId) -> bool) {
        let named = |faces: &mut dyn Iterator<Item = FaceId>| faces.filter(|face| off(*face)).collect::<BTreeSet<FaceId>>();
        let settle = |log: &mut Log| {
            let faces = named(&mut log.off().values().flatten().copied());
            log.settled(&faces);
            log.flush();
        };
        self.confirmed().for_each(|confirmed| settle(&mut locked(&confirmed.log)));
        if let Some(log) = &mut self.deletion {
            settle(log);
        }
        let faces = named(&mut self.record.off().map(|(_, face, _)| face));
        self.settle(faces);
    }

    /// Takes the fonts `faces` off the record of the moves that turned them off. Returns whether that
    /// is done; else the next [`turn_on`] tries again.
    fn settle(&mut self, faces: BTreeSet<FaceId>) -> bool {
        self.unsaved.retain(|face| !faces.contains(face));
        let done = self.record.settled(&faces);
        if done {
            self.turning_on.retain(|face| !faces.contains(face));
        } else {
            self.turning_on.extend(faces);
        }
        done
    }

    /// Whether the file at `path` is on its way to the trash: it waits for its move, or the move is
    /// under way.
    pub(super) fn leaving(&self, path: &Path) -> bool {
        self.plans().any(|plan| plan.moves(path))
    }

    /// The files on their way to the trash.
    pub(super) fn leaving_files(&self) -> BTreeSet<PathBuf> {
        self.plans().flat_map(Plan::paths).map(Path::to_path_buf).collect()
    }

    /// Tells the activation worker which files are on their way, so it registers none of them.
    fn tell(&self, activation: &mut Activation) {
        activation.request(Request::Leaving(self.leaving_files().into_iter().collect()));
    }

    /// Whether Undo has a move to take back.
    pub(super) fn undoable(&self) -> bool {
        self.record.undoable()
    }
}

impl Library {
    /// Moves files to the trash with `trasher` in place of the system's.
    #[cfg(test)]
    pub(crate) fn set_trasher(&mut self, trasher: Arc<dyn Trasher>) {
        self.trash.trasher = trasher;
    }
}

/// The files with a copy of a font of `family`, listed or hidden, by their place in
/// [`Snapshot::files`].
fn files_of(snapshot: &Snapshot, family: &Family) -> impl Iterator<Item = u32> {
    let copies = snapshot.faces_of(family).iter().flat_map(move |face| snapshot.copies(face).iter().chain(snapshot.hidden_copies(face)));
    copies.map(|copy| copy.file)
}

/// What `subject` loses. Families lose their files in the library's folders, hidden copies included,
/// or only those in the folder a view shows and below it. Files the system goes on using stay.
fn find(library: &Library, subject: &Subject) -> Found {
    let snapshot = &library.snapshot;
    let mut found = Found::default();
    let (mut files, mut moving, mut away): (BTreeSet<u32>, BTreeSet<u32>, BTreeSet<&Path>) = Default::default();
    let reached = |path: &Path| !library.status.unavailable.iter().any(|root| path.starts_with(root));
    let (families, asked, folder): (Vec<_>, Vec<u32>, _) = match subject {
        Subject::Families(keys) => {
            let families: Vec<_> = keys.iter().filter_map(|key| snapshot.family(key)).collect();
            let files = families.iter().flat_map(|family| files_of(snapshot, family)).collect();
            (families, files, library.shown_folder())
        }
        Subject::Files(paths) => {
            let at = |path: &PathBuf| snapshot.files.binary_search_by(|file| file.key.path.cmp(path)).ok();
            (Vec::new(), paths.iter().filter_map(at).filter_map(|at| u32::try_from(at).ok()).collect(), None)
        }
    };
    for file in asked {
        let Some(entry) = snapshot.files.get(file as usize) else { continue };
        if snapshot.file_origin(file).is_some() {
            found.installed = true;
        } else if folder.is_some_and(|folder| !entry.key.path.starts_with(folder)) {
            found.elsewhere = true;
        } else if library.trash.leaving(&entry.key.path) {
            moving.insert(file);
        } else if reached(&entry.key.path) {
            files.insert(file);
        } else {
            away.insert(&entry.key.path);
        }
    }
    found.moving = moving.len();
    found.away = away.into_iter().map(Path::to_path_buf).collect();
    let in_folder = files.len();
    files.retain(|&file| !snapshot.files.get(file as usize).is_some_and(|entry| library.is_installed(&entry.key.path)));
    found.installed_here = in_folder - files.len();
    let entry = |file: &u32| {
        let entry = snapshot.files.get(*file as usize)?;
        Some((entry.key.path.clone(), entry.faces.iter().map(|face| face.id).collect::<Vec<FaceId>>()))
    };
    let mut plan = Plan { files: files.iter().filter_map(entry).collect(), stamps: BTreeMap::new() };
    let stuck: HashSet<PathBuf> = plan.stuck(library.activation.state()).into_iter().map(Path::to_path_buf).collect();
    found.stuck = stuck.len();
    plan.files.retain(|(path, _)| !stuck.contains(path));
    plan.stamps = match subject {
        Subject::Families(_) => plan.paths().filter_map(|path| Some((path.to_path_buf(), Stamp::at(path)?))).collect(),
        // The user picked the file by what the library read in it, so one put in its place since stays.
        Subject::Files(_) => {
            let entries = files.iter().filter_map(|&file| snapshot.files.get(file as usize));
            entries.filter(|entry| plan.moves(&entry.key.path)).map(|entry| (entry.key.path.clone(), entry.key.stamp)).collect()
        }
    };

    let moving: HashSet<&Path> = plan.paths().collect();
    let moves = |file: u32| snapshot.files.get(file as usize).is_some_and(|entry| moving.contains(entry.key.path.as_path()));
    let loses = |family: &&&Family| files_of(snapshot, family).any(moves);
    found.families = families.iter().filter(loses).map(|family| Arc::clone(&family.name)).collect();
    let family_of = |id: &FaceId| snapshot.face(*id).and_then(|face| snapshot.family_of(face)).map(|family| &family.key);
    match subject {
        Subject::Families(keys) => {
            let keys: HashSet<&FamilyKey> = keys.iter().collect();
            let outside = |id: &FaceId| family_of(id).is_some_and(|key| !keys.contains(key));
            found.others = plan.files.iter().any(|(_, faces)| faces.iter().any(outside));
        }
        Subject::Files(_) => {
            // Styles listed on their own have a key each, of one family all the same.
            let names = |faces: &[FaceId]| faces.iter().filter_map(family_of).map(FamilyKey::folded_family).collect::<HashSet<_>>().len();
            found.others = plan.files.iter().any(|(_, faces)| names(faces) > 1);
            found.last = takes_last_copy(library, &plan);
        }
    }
    found.plan = plan;
    found
}

/// Whether moving the files of `plan` leaves a font of them without a copy, as Settings ›
/// Duplicates tells it ([`Library::lost_copies`]).
fn takes_last_copy(library: &Library, plan: &Plan) -> bool {
    !library.lost_copies(&plan.paths().map(Path::to_path_buf).collect()).is_empty()
}

/// Adds to `off`, the fonts a move of `plan` turns off by their files, the other copies that keep
/// one of them, so that [`turn_on`] activates it from one after the move. Such a copy is in the
/// library's folders, moves neither now nor with an earlier move, is on disk as the library read it
/// and wasn't found damaged. Hidden copies count while no listed one does.
fn hold_by_copies(library: &Library, plan: &Plan, off: &mut BTreeMap<PathBuf, BTreeSet<FaceId>>) {
    let snapshot = &library.snapshot;
    let keeps = |file: &&FileEntry| {
        let path = &file.key.path;
        !plan.moves(path) && !library.trash.leaving(path) && !damaged(file) && unchanged(path, file.key.stamp)
    };
    let keeping = |copies: &[FaceCopy]| -> Vec<PathBuf> {
        let own = copies.iter().filter(|copy| snapshot.file_origin(copy.file).is_none());
        let files = own.filter_map(|&copy| snapshot.scanned(copy)).map(|(file, _)| file);
        files.filter(keeps).map(|file| file.key.path.clone()).collect()
    };
    let faces: BTreeSet<FaceId> = off.values().flatten().copied().collect();
    for face in faces.into_iter().filter_map(|face| snapshot.face(face)) {
        let mut by = keeping(snapshot.copies(face));
        if by.is_empty() {
            by = keeping(snapshot.hidden_copies(face));
        }
        for path in by {
            off.entry(path).or_default().insert(face.id);
        }
    }
}

/// A line for each folder that loses files of `plan`, with how many.
fn folders(plan: &Plan, words: &LibraryWords, format: &Format) -> Vec<Label> {
    let mut folders: BTreeMap<&Path, u64> = BTreeMap::new();
    for folder in plan.paths().filter_map(Path::parent) {
        *folders.entry(folder).or_default() += 1;
    }
    let line = |(folder, count): (&Path, u64)| {
        let files = words.trash_files.text(count, &format.integer(count)).to_string();
        Label::from(words.trash_folder.fill(&[("folder", folder.display().to_string().as_str()), ("files", files.as_str())]).to_string())
    };
    folders.into_iter().map(line).collect()
}

/// Why this window can't tell which files the system uses; `None` while it can.
pub(super) fn unknown(library: &Library, words: &LibraryWords) -> Option<String> {
    if !library.activation.is_running() {
        return Some(words.trash_no_worker.as_str().to_owned());
    }
    if library.activation.state().knows_registered() {
        return None;
    }
    Some(library.activation.refused(words).map_or_else(|| words.trash_cant_tell.as_str().to_owned(), |why| why.as_str().to_owned()))
}

/// The files activation may be using: those it registered, and those a registered link leads to or
/// through. A registration names the path the library had for the file.
pub(super) struct Used {
    state: Arc<ActivationState>,
    /// The files and links behind the registered ones, by where they are.
    behind: HashSet<PathBuf>,
}

impl Used {
    pub(super) fn of(state: Arc<ActivationState>) -> Used {
        let behind = behind(state.registered().keys());
        Used { state, behind }
    }

    /// Whether the system may be using the file or link at `path` for activation.
    pub(super) fn holds(&self, path: &Path) -> bool {
        self.state.may_use(path) || place(path).is_some_and(|place| self.behind.contains(&place))
    }
}

/// The files and links the files `registered` are or lead through, by where they are.
fn behind<'p>(registered: impl IntoIterator<Item = &'p PathBuf>) -> HashSet<PathBuf> {
    registered.into_iter().filter_map(|path| trail(path)).flatten().collect()
}

/// Whether a face in `state` is wanted, or was refused.
fn wanted(state: &FaceState) -> bool {
    matches!(state, FaceState::Active | FaceState::Pending | FaceState::Waiting(_) | FaceState::Blocked(_) | FaceState::Failed(_))
}

/// Whether the user wants `face` active, or the worker has yet to handle a request about it.
fn is_on(state: &ActivationState, face: FaceId) -> bool {
    state.file(face).is_some() || *state.face(face) == FaceState::Pending
}

/// Whether the user wants `face` active, or activation was asked for it.
fn wants(state: &ActivationState, face: FaceId) -> bool {
    state.file(face).is_some() || wanted(state.face(face))
}

/// The wording of `other` on macOS and Linux, of `windows` on Windows, which calls its trash the
/// Recycle Bin.
fn per_os<'a, T>(other: &'a T, windows: &'a T) -> &'a T {
    if cfg!(windows) { windows } else { other }
}

/// Asks whether to move the files of `subject` to the trash: of families, in a folder's view the
/// files in that folder, in any other view all their files in the library's folders. The prompt
/// names each folder that loses files, and says which files stay. It keeps the files it asks about,
/// so a change of the view or the library while it is open moves no others. Says why instead when
/// none of them can move, when this window can't tell what the system uses, or when active fonts
/// among them can't be deactivated now.
pub(super) fn ask(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format, subject: Subject) {
    let Found { plan, families, installed, installed_here, stuck, away, moving, elsewhere, others, last } = find(library, &subject);
    let title = per_os(&words.trash_title, &words.trash_title_windows).clone();
    let counted = |n: usize| (n as u64, format.integer(n as u64));
    let mut stay: Vec<Label> = Vec::new();
    if installed_here > 0 {
        let (n, text) = counted(installed_here);
        stay.push(words.trash_installed_here.text(n, &text).into());
    }
    if stuck > 0 {
        let (n, text) = counted(stuck);
        stay.push(words.trash_stuck.text(n, &text).into());
    }
    if moving > 0 {
        let (n, text) = counted(moving);
        stay.push(words.trash_moving.text(n, &text).into());
    }
    if !away.is_empty() {
        let (n, text) = counted(away.len());
        stay.push(words.trash_away.text(n, &text).into());
    }
    let name_away = |prompt: StandardPrompt| {
        if away.is_empty() {
            return prompt;
        }
        let files: Vec<String> = away.iter().map(|path| path.display().to_string()).collect();
        prompt.details(words.trash_away_files.clone(), Label::from(files.join("\n")))
    };
    if plan.files.is_empty() {
        if stay.is_empty() {
            stay.push(if elsewhere { words.trash_none_here.clone() } else { words.trash_unmovable.clone() });
        }
        let mut stay = stay.into_iter();
        let prompt = StandardPrompt::custom(stay.next().unwrap_or_default()).title(title);
        dialogs.open(name_away(stay.fold(prompt, StandardPrompt::paragraph)));
        return;
    }
    if let Some(why) = unknown(library, words) {
        dialogs.open(StandardPrompt::custom(Label::from(words.trash_unknown.fill(&[("reason", why.as_str())]).to_string())).title(title));
        return;
    }
    let state = library.activation.state_arc();
    let mut held = plan.held_faces(&state, &library.snapshot);
    library.divert(|path| plan.moves(path), &mut held);
    let counted = plan.active(&state, &held);
    let active = counted.len() as u64;
    if active > 0
        && let Some(why) = library.activation.refused(words)
    {
        dialogs.open(StandardPrompt::custom(Label::from(words.trash_refused.fill(&[("reason", why.as_str())]).to_string())).title(title));
        return;
    }
    let count = plan.files.len() as u64;
    let files = words.trash_files.text(count, &format.integer(count)).to_string();
    let question = match &subject {
        Subject::Families(_) => {
            let what = match families.as_slice() {
                [name] => name.to_string(),
                names => words.trash_families.text(names.len() as u64, &format.integer(names.len() as u64)).to_string(),
            };
            per_os(&words.trash_question, &words.trash_question_windows).fill(&[("what", what.as_str()), ("files", files.as_str())])
        }
        Subject::Files(_) => {
            let name = plan.paths().next().filter(|_| count == 1).and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
            per_os(&words.trash_files_question, &words.trash_files_question_windows).fill(&[("files", name.unwrap_or(files).as_str())])
        }
    };
    let mut prompt = StandardPrompt::custom(Label::from(question.to_string())).title(title.clone());
    if last {
        prompt = prompt.paragraph(words.trash_last_copy.clone());
    }
    if others {
        prompt = prompt.paragraph(words.trash_note.clone());
    }
    if active > 0 {
        prompt = prompt.paragraph(words.trash_deactivates.text(active, &format.integer(active)));
    }
    if installed {
        prompt = prompt.paragraph(words.trash_installed_stay.clone());
    }
    if elsewhere {
        prompt = prompt.paragraph(words.trash_elsewhere_stay.clone());
    }
    prompt = name_away(stay.into_iter().fold(prompt, StandardPrompt::paragraph));
    prompt = prompt.paragraph(words.trash_by_folder.clone()).lines(folders(&plan, words, format));
    // Cancel is the default button, so the move is not the highlighted one.
    dialogs.open(
        prompt
            .button(PromptChoice::Proceed, title)
            .button(PromptChoice::Cancel, cancel.clone())
            .default_choice(PromptChoice::Cancel)
            .tag(TrashFiles { plan, subject, counted, last }),
    );
}

/// Starts the move the Move to Trash prompt asked about, once the user confirmed it: the fonts
/// active from its files are deactivated, those on their way to one of its files go to a copy that
/// stays, and [`pump`] moves the files once activation has let go of them. Asks again when that would
/// turn off a font the prompt did not count, one that became active from its files since, or when a
/// file asked for by name now holds a font's last copy and the prompt did not say so.
pub(super) fn take_answer(library: &mut Library, answer: &mut PromptAnswer) {
    if answer.choice != PromptChoice::Proceed {
        return;
    }
    let Some(TrashFiles { mut plan, subject, counted, last }) = answer.take_tag::<TrashFiles>() else { return };
    // An earlier move may have been confirmed since the prompt opened.
    plan.files.retain(|(path, _)| !library.trash.leaving(path));
    if plan.files.is_empty() {
        return;
    }
    // Another copy may have gone, or been confirmed to go, since the prompt opened.
    if let Subject::Files(paths) = &subject
        && !last
        && takes_last_copy(library, &plan)
    {
        library.ask(Action::AskTrashFiles(paths.clone()));
        return;
    }
    let state = library.activation.state_arc();
    let paths: Vec<PathBuf> = plan.paths().map(Path::to_path_buf).collect();
    let record = |off: BTreeMap<PathBuf, BTreeSet<FaceId>>| Log::start(library.trash.record.folder(), &paths, off);
    let log;
    if state.refused.is_none() {
        let mut held = plan.held_faces(&state, &library.snapshot);
        let diverted = library.divert(|path| plan.moves(path), &mut held);
        if !plan.active(&state, &held).is_subset(&counted) {
            library.ask(match subject {
                Subject::Families(keys) => Action::AskTrash(keys),
                Subject::Files(paths) => Action::AskTrashFiles(paths),
            });
            return;
        }
        let mut off = plan.turned_off(&state, &held);
        // Deleting one file of a font leaves it on from another.
        if matches!(subject, Subject::Files(_)) {
            hold_by_copies(library, &plan, &mut off);
        }
        // On the record before activation hears of them, so none is off without it.
        log = record(off);
        let (faces, installed): (Vec<FaceId>, Vec<FaceId>) = held.into_iter().partition(|&face| changeable(state.face(face)));
        // A font installed since it was activated is still registered from its library file.
        if !installed.is_empty() {
            library.activation.request(Request::Deactivate(installed));
        }
        library.change_activation(&Target::Faces(faces), Change::Deactivate);
        if !diverted.is_empty() {
            library.activate_each(diverted);
        }
    } else {
        log = record(BTreeMap::new());
    }
    library.trash.waiting.push_back(Confirmed { plan, log: Arc::new(Mutex::new(log)) });
    library.trash.tell(&mut library.activation);
}

/// Moves the files of the first waiting move that the activation worker let go of and registers no
/// more, one move at a time and off the window's thread, reports the move once it is done
/// ([`report`]), and turns fonts on again whose file a move left in place ([`turn_on`]).
pub(super) fn pump(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, format: &Format) {
    if library.trash.moving.is_none() {
        let state = library.activation.state_arc();
        let ready = |plan: &Plan| library.knows_installed() && plan.paths().all(|path| state.leaving().contains(path));
        // A worker that ended answers no more; the move then reports why its files stay.
        let next = library.trash.waiting.iter().position(|confirmed| ready(&confirmed.plan) || !library.activation.is_running());
        if let Some(confirmed) = next.and_then(|at| library.trash.waiting.remove(at)) {
            start(library, confirmed, words);
        }
    }
    report(library, dialogs, words, format);
    turn_on(library);
}

/// Reports the move under way once it ended, whichever way: a polite announcement and a notice of
/// the files moved, which offers Undo, and a prompt listing each file that stayed and why, and how
/// many fonts in them the move left deactivated.
fn report(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, format: &Format) {
    let Some(moving) = &library.trash.moving else { return };
    let result = match moving.done.try_recv() {
        Err(TryRecvError::Empty) => return,
        Ok(done) => Some(done),
        Err(TryRecvError::Disconnected) => None,
    };
    let Some(Moving { confirmed: Confirmed { plan, log: shared }, mut stayed, .. }) = library.trash.moving.take() else { return };
    library.trash.tell(&mut library.activation);
    let mut log = locked(&shared);
    let moved = match result {
        Some((moved, more)) => {
            stayed.extend(more);
            moved
        }
        // The move broke off; what it did is on the record.
        None => {
            log::error!("a move to the trash broke off");
            log.settle(&Listing::new(library.trash.trasher.as_ref()));
            let known: HashSet<PathBuf> = stayed.iter().map(|(path, _)| path.clone()).collect();
            let left = plan.paths().filter(|path| !known.contains(*path) && !log.holds(path) && there(path));
            stayed.extend(left.map(|path| (path.to_path_buf(), words.trash_broke_off.as_str().to_owned())));
            plan.paths().filter(|path| log.holds(path)).count()
        }
    };
    let off = log.off().clone();
    let back = log.close();
    drop(log);
    let (reachable, name) = (back.reachable, back.name.clone());
    let no_folder = || library.trash.record.folder().is_none().then(|| words.trash_no_data_folder.as_str().to_owned());
    let unsaved = back.unsaved.clone().or_else(no_folder);
    library.trash.record.push(back);
    if moved > 0 {
        let done = per_os(&words.trash_done, &words.trash_done_windows).text(moved as u64, &format.integer(moved as u64));
        announce(&library.repaint, done.to_string(), Politeness::Polite);
        library.trash.done = Some(Done { moved, back: reachable, name: Some(name), unsaved });
    }
    turn_on(library);
    if !stayed.is_empty() {
        let count = stayed.len() as u64;
        let prompt = StandardPrompt::custom(words.trash_failed.text(count, &format.integer(count))).title(words.trash_failed_title.clone());
        let mut lines = file_lines(words, &stayed);
        let stayed: HashSet<&Path> = stayed.iter().map(|(path, _)| path.as_path()).collect();
        let state = library.activation.state();
        let off = off.iter().filter(|(path, _)| stayed.contains(path.as_path())).flat_map(|(_, faces)| faces);
        let off: BTreeSet<&FaceId> = off.filter(|&&face| *state.face(face) == FaceState::Inactive).collect();
        if !off.is_empty() {
            let count = off.len() as u64;
            lines.push(words.trash_left_off.text(count, &format.integer(count)).into());
        }
        dialogs.open(prompt.lines(lines));
    }
    // The next move starts in the next pass.
    if !library.trash.waiting.is_empty() {
        library.repaint.request_repaint();
    }
}

/// How long the window waits before it tells a move's record again that another window has open.
const TELL_AGAIN: Duration = Duration::from_secs(1);

/// What to do about a font that a move turned off, for a file the font is in.
enum Again<'p> {
    /// The file is there: the font goes on from it.
    From(&'p Path),
    /// The file's folder can't be reached: the font waits for it, as any wanted font does.
    Wait,
    /// It doesn't show yet.
    Later,
    /// The file or its library folder is gone, or the font is on.
    Settled,
}

/// Activates the fonts again that moves turned off and whose file they left in place: moves of this
/// session, and those of earlier ones and of other windows, which the record tells of. A font is off
/// the record once activation is done with it, unless it is off as that could not be saved. Nothing
/// is turned on that the user turned off since ([`State::call_off`]), that is on already, or whose
/// file is in the trash or gone. While this window can't change activation, another one may, and the
/// record keeps the fonts.
fn turn_on(library: &mut Library) {
    let state = library.activation.state_arc();
    if state.refused.is_some() || !state.knows_registered() || !library.activation.is_running() {
        library.trash.turning_on.clear();
        library.trash.stale = true;
        library.trash.read_at = None;
        return;
    }
    if library.trash.stale {
        if library.trash.read_at.is_none_or(|at| at.elapsed() >= TELL_AGAIN) {
            library.trash.read_again();
        }
        if library.trash.stale {
            library.repaint.request_repaint_after(TELL_AGAIN);
        }
    }
    if library.trash.record.off().next().is_none() {
        library.trash.turning_on.clear();
        return;
    }
    let done = |face: &FaceId| *state.face(*face) != FaceState::Pending;
    let done = library.trash.turning_on.iter().copied().filter(done);
    let (unsaved, done): (BTreeSet<FaceId>, BTreeSet<FaceId>) = done.partition(|&face| state.error.is_some() && !is_on(&state, face));
    library.trash.turning_on.retain(|face| !unsaved.contains(face));
    library.trash.unsaved.extend(unsaved);
    settle(library, done);
    let (asks, settled) = library.turned_off(&state);
    if asks.is_empty() && settled.is_empty() {
        return;
    }
    // Another window may have turned them on, and the user off again, since this one looked.
    library.trash.record.read(&Listing::unlisted());
    let (asks, settled) = library.turned_off(&state);
    settle(library, settled);
    if !asks.is_empty() {
        library.trash.turning_on.extend(asks.iter().map(|(face, _)| *face));
        library.activate_each(asks);
    }
}

/// [`State::settle`], tried again in a while when another window has a record open.
fn settle(library: &mut Library, faces: BTreeSet<FaceId>) {
    if !faces.is_empty() && !library.trash.settle(faces) {
        library.repaint.request_repaint_after(TELL_AGAIN);
    }
}

impl Library {
    /// The fonts on the record of the moves that turned them off, but for those activation was asked
    /// for: those to activate now, each from the file beside it, or from the one the worker finds
    /// while its folder can't be reached, and those there is nothing to do about.
    fn turned_off(&self, state: &ActivationState) -> (Vec<(FaceId, Option<PathBuf>)>, BTreeSet<FaceId>) {
        let mut fonts: BTreeMap<FaceId, Vec<Again>> = BTreeMap::new();
        let asked = |face: &FaceId| self.trash.turning_on.contains(face) || self.trash.unsaved.contains(face);
        for (path, face, mounted) in self.trash.record.off().filter(|(_, face, _)| !asked(face)) {
            fonts.entry(face).or_default().push(self.again(state, face, path, mounted));
        }
        let (mut asks, mut settled) = (Vec::new(), BTreeSet::new());
        for (face, files) in fonts {
            let there = || files.iter().filter_map(|file| if let Again::From(path) = file { Some(*path) } else { None });
            let preferred = self.snapshot.face(face).and_then(|record| self.snapshot.preferred(record)).map(|(file, _)| file.key.path.as_path());
            let from = there().find(|path| active_from(state, face, path)).or_else(|| there().find(|path| Some(*path) == preferred));
            let some = |what: fn(&Again) -> bool| files.iter().any(what);
            match from.or_else(|| there().next()) {
                Some(path) => asks.push((face, Some(path.to_path_buf()))),
                None if some(|file| matches!(file, Again::Later)) => {}
                None if some(|file| matches!(file, Again::Wait)) => asks.push((face, None)),
                None => {
                    settled.insert(face);
                }
            }
        }
        (asks, settled)
    }

    /// What to do about `face`, which a move turned off, for its file at `path`; `mounted` tells
    /// whether the file's volume is there.
    fn again<'p>(&self, state: &ActivationState, face: FaceId, path: &'p Path, mounted: bool) -> Again<'p> {
        if is_on(state, face) {
            return Again::Settled;
        }
        if !self.in_library(path) {
            // Data that can't be read names no folders, and may be restored.
            return if self.marks.read_only().is_some() { Again::Later } else { Again::Settled };
        }
        if self.trash.leaving(path) {
            return Again::Later;
        }
        if Stamp::at(path).is_some() {
            return Again::From(path);
        }
        let mut roots = self.marks.data().folders.iter().map(|folder| &folder.path).filter(|root| path.starts_with(root));
        if mounted && roots.all(|root| root.is_dir()) {
            return Again::Settled;
        }
        // The worker looks the font up in the library.
        if self.snapshot.face(face).is_some() { Again::Wait } else { Again::Later }
    }

    /// Deactivates the fonts of `off` for a deletion in Settings › Duplicates, each on the record first
    /// by the files that hold it, until [`Library::turn_on_after_deletion`].
    pub(super) fn turn_off_for_deletion(&mut self, off: BTreeMap<PathBuf, BTreeSet<FaceId>>) {
        let faces: BTreeSet<FaceId> = off.values().flatten().copied().collect();
        // On the record before activation hears of them, so none is off without it.
        let log = Log::start(self.trash.record.folder(), &[], off);
        self.change_activation(&Target::Faces(faces.into_iter().collect()), Change::Deactivate);
        self.trash.deletion = Some(log);
    }

    /// Activates those fonts again, from the files that are still there.
    pub(super) fn turn_on_after_deletion(&mut self) {
        if let Some(mut log) = self.trash.deletion.take() {
            self.trash.record.push(log.close());
            turn_on(self);
        }
    }

    /// Leaves the fonts off that moves to the trash turned off, as the app deactivates every font when
    /// it closes.
    pub(crate) fn leave_moved_fonts_off(&mut self) {
        self.trash.call_off(|_| true);
    }
}

/// Takes the fonts that moves and deletions turned off from the record in the library's data folder
/// `data`, so that no session turns them on again: they are all deactivated, without a window.
/// Returns whether none is left there; another process may have a move open, or the disk be full.
pub(crate) fn leave_all_off(data: &Path) -> bool {
    let file = data.join(RECORD_FILE);
    let (mut record, _) = Record::beside(&file);
    let faces: BTreeSet<FaceId> = record.off().map(|(_, face, _)| face).collect();
    record.settled(&faces);
    // What the next session will read.
    let (record, whole) = Record::beside(&file);
    whole && record.off().next().is_none()
}

/// A line for each of `files` with the reason it is listed.
fn file_lines(words: &LibraryWords, files: &[(PathBuf, String)]) -> Vec<Label> {
    let line =
        |(path, why): &(PathBuf, String)| words.trash_failed_file.fill(&[("file", path.display().to_string().as_str()), ("reason", why.as_str())]);
    files.iter().map(|file| Label::from(line(file).to_string())).collect()
}

/// Puts the files of a move back into their folders, where the folder watcher finds them: the move
/// whose notice asked, else the last one Undo can take back. Says how it went: a polite
/// announcement of the files put back, and a prompt listing each file that was not and why. Those
/// stay on the record, so Undo can try them again while the trash holds them.
pub(super) fn undo(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, format: &Format) {
    let State { record, trasher, asked, done, .. } = &mut library.trash;
    let asked = asked.take();
    let roots = super::roots_of(&library.marks);
    let taken = record.take(&Listing::new(&**trasher), asked.as_deref());
    let mut log = match taken {
        Taken::Open(log) => *log,
        taken => {
            let why = if matches!(taken, Taken::Busy) { &words.trash_undo_busy } else { &words.trash_undo_nothing };
            dialogs.open(StandardPrompt::custom(why.clone()).title(words.trash_undo_title.clone()));
            library.trash.forget_taken_back();
            return;
        }
    };
    done.take_if(|done| done.name.as_deref() == Some(log.name()));
    log.set_roots(roots);
    let (back, failed) = log.put_back(&Disk);
    let again = failed.iter().any(|(_, why)| *why != NotBack::Gone);
    record.put(log, again);
    let gone = per_os(&words.trash_gone, &words.trash_gone_windows).as_str();
    let why = |why: NotBack| match why {
        NotBack::Gone => gone.to_owned(),
        NotBack::Away => words.trash_folder_away.as_str().to_owned(),
        NotBack::Failed(why) => why,
    };
    let failed: Stayed = failed.into_iter().map(|(from, not_back)| (from, why(not_back))).collect();
    if back > 0 {
        announce(&library.repaint, words.trash_put_back.text(back, &format.integer(back)).to_string(), Politeness::Polite);
    }
    if !failed.is_empty() {
        let count = failed.len() as u64;
        let prompt = StandardPrompt::custom(words.trash_undo_failed.text(count, &format.integer(count))).title(words.trash_undo_title.clone());
        dialogs.open(prompt.lines(file_lines(words, &failed)));
    }
}

/// The notice of the last move to the trash, with Undo when it can put files back. Closing it
/// leaves Undo in the menu.
pub(super) fn notices(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let Some(Done { moved, back, name, unsaved }) = &library.trash.done else { return };
    let (moved, back) = (*moved, *back);
    let env = Env::of(ui);
    let format = env.format();
    let count = |n: usize| (n as u64, format.integer(n as u64));
    let (n, text) = count(moved);
    let mut notice = Notice::new(Tone::Good, per_os(&words.trash_done, &words.trash_done_windows).text(n, &text)).layout(NoticeLayout::Bar);
    let mut lines = Vec::new();
    if back > 0 {
        notice = notice.action(NoticeAction::new(words.trash_undo.clone()));
        if back < moved {
            let (n, text) = count(back);
            lines.push(words.trash_undo_some.text(n, &text).to_string());
        }
        if let Some(why) = unsaved {
            lines.push(words.trash_unsaved.fill(&[("reason", why.as_str())]).to_string());
        }
    }
    if !lines.is_empty() {
        notice = notice.lines(lines);
    }
    let name = name.clone();
    let out = notice.dismiss().show(ui);
    if out.action == Some(0) {
        library.trash.asked = name;
        library.ask(Action::UndoTrash);
    } else if out.dismissed {
        library.trash.done = None;
    }
}

/// Moves the files of a move that the system doesn't use, and that are as the prompt found them, on a
/// thread of its own; the others stay.
fn start(library: &mut Library, confirmed: Confirmed, words: &LibraryWords) {
    let cant_tell = unknown(library, words);
    let (mut paths, mut stayed): (Vec<PathBuf>, Stayed) = (Vec::new(), Vec::new());
    for path in confirmed.plan.paths() {
        let installed = || library.is_installed(path).then(|| words.trash_is_installed.as_str().to_owned());
        match cant_tell.clone().or_else(installed) {
            Some(why) => {
                locked(&confirmed.log).stayed(path);
                stayed.push((path.to_path_buf(), why));
            }
            None => paths.push(path.to_path_buf()),
        }
    }
    let (send, receive) = mpsc::channel();
    let trasher = Arc::clone(&library.trash.trasher);
    let wake = WakeAtEnd(library.repaint.clone());
    let stays: Arc<Stays> = Arc::new(why_it_stays(library.activation.state_reader(), confirmed.plan.stamps.clone(), words));
    let (on_thread, thread_log, thread_stays, thread_send) = (paths.clone(), Arc::clone(&confirmed.log), Arc::clone(&stays), send.clone());
    let spawned = std::thread::Builder::new().name("font-trash".into()).spawn(move || {
        // The sender goes before the window wakes, so a move that breaks off is heard of too.
        let _wake = wake;
        let send = thread_send;
        let _ = send.send(move_all(trasher.as_ref(), &on_thread, &thread_log, &*thread_stays));
    });
    if let Err(e) = spawned {
        log::warn!("moving fonts to the trash on the window's thread: {e}");
        let _ = send.send(move_all(library.trash.trasher.as_ref(), &paths, &confirmed.log, &*stays));
    }
    library.trash.moving = Some(Moving { done: receive, confirmed, stayed });
}

/// Wakes the window when it goes, however its thread ends.
struct WakeAtEnd(Context);

impl Drop for WakeAtEnd {
    fn drop(&mut self) {
        self.0.request_repaint();
    }
}

/// Why a file has to stay where it is now; `None` when it may move.
type Stays = dyn Fn(&Path) -> Option<String> + Send + Sync;

/// Tells right before a file moves why it has to stay: it is not the file whose stamp is in `stamps`,
/// or the system may use it, by the newest state `newest` gives. Activation goes on beside the move.
fn why_it_stays<N>(newest: N, stamps: BTreeMap<PathBuf, Stamp>, words: &LibraryWords) -> impl Fn(&Path) -> Option<String> + Send + Sync + use<N>
where
    N: Fn() -> Arc<ActivationState> + Send + Sync + 'static,
{
    let text = |label: &Label| label.as_str().to_owned();
    let (gone, away, changed) = (text(&words.duplicates_gone), text(&words.trash_folder_away), text(&words.trash_changed));
    let (still_active, unknown) = (text(&words.trash_still_active), text(&words.trash_cant_tell));
    let used = Mutex::new(Used::of(newest()));
    move |path: &Path| {
        let Some(now) = Stamp::at(path) else {
            return Some(if path.parent().is_some_and(Path::is_dir) { gone.clone() } else { away.clone() });
        };
        if !stamps.get(path).is_some_and(|asked| unreplaced(*asked, now)) {
            return Some(changed.clone());
        }
        let state = newest();
        let mut used = used.lock().unwrap_or_else(PoisonError::into_inner);
        if used.state.generation != state.generation {
            *used = Used::of(Arc::clone(&state));
        }
        used.holds(path).then(|| if state.knows_registered() { still_active.clone() } else { unknown.clone() })
    }
}

/// Moves each of `paths` to the trash with `trasher`, unless it `stays` as its turn comes: how many
/// moved, and each that stayed with the reason. The files are on the record `log` as they move.
fn move_all(trasher: &dyn Trasher, paths: &[PathBuf], log: &Mutex<Log>, stays: &Stays) -> (usize, Stayed) {
    let (mut moved, mut stayed): (usize, Stayed) = (0, Vec::new());
    for some in paths.chunks(trasher.at_once().max(1)) {
        let mut going: Vec<PathBuf> = Vec::new();
        for path in some {
            match stays(path) {
                Some(why) => {
                    locked(log).stayed(path);
                    stayed.push((path.clone(), why));
                }
                None => going.push(path.clone()),
            }
        }
        if going.is_empty() {
            continue;
        }
        let results = trasher.trash(&going);
        let trash = Listing::new(trasher);
        for (path, result) in going.iter().zip(results) {
            match result {
                Ok(Some(trashed)) => {
                    locked(log).trashed(trashed);
                    moved += 1;
                }
                Ok(None) => {
                    locked(log).look(&trash, path);
                    moved += 1;
                }
                // The system may report a file it moved.
                Err(_) if locked(log).look(&trash, path) => moved += 1,
                Err(why) => stayed.push((path.clone(), why)),
            }
        }
    }
    // Here, as the window's thread closes the record.
    locked(log).flush();
    (moved, stayed)
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::record::Move;
    use super::*;
    use crate::library::flow_tests::temp_folder;

    /// Where the trash is, and what the computer's file systems can do.
    #[derive(Clone, Copy, Debug)]
    struct Volumes {
        /// The trash is on another volume than the fonts.
        across: bool,
        /// Files can have hard links.
        links: bool,
    }

    const ONE: Volumes = Volumes { across: false, links: true };

    /// The computer's files, until the app dies: after so many changes, or halfway through the copy
    /// that would be the last of them.
    struct Stops {
        volumes: Volumes,
        trash: PathBuf,
        after: Option<usize>,
        torn: bool,
        done: AtomicUsize,
    }

    impl Stops {
        fn new(volumes: Volumes, trash: &Path, after: Option<usize>, torn: bool) -> Stops {
            Stops { volumes, trash: trash.to_path_buf(), after, torn, done: AtomicUsize::new(0) }
        }

        fn die_at(&self, done: usize) {
            assert!(self.after != Some(done), "the app dies here, as this test wants");
        }

        fn step(&self, change: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
            self.die_at(self.done.load(Ordering::SeqCst));
            change()?;
            self.die_at(self.done.fetch_add(1, Ordering::SeqCst) + 1);
            Ok(())
        }

        fn copy_by(&self, at: &Path, to: &Path, copy: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
            let next = self.done.load(Ordering::SeqCst) + 1;
            if self.torn && self.after == Some(next) {
                let whole = std::fs::read(at)?;
                std::fs::write(to, whole.get(..whole.len() / 2).unwrap_or_default())?;
                self.die_at(next);
            }
            self.step(copy)
        }

        fn crosses(&self, at: &Path, to: &Path) -> bool {
            self.volumes.across && at.starts_with(&self.trash) != to.starts_with(&self.trash)
        }
    }

    impl Steps for Stops {
        fn link(&self, at: &Path, to: &Path) -> io::Result<()> {
            if !self.volumes.links {
                return Err(ErrorKind::Unsupported.into());
            }
            if self.crosses(at, to) {
                return Err(ErrorKind::CrossesDevices.into());
            }
            self.step(|| Disk.link(at, to))
        }

        fn create(&self, to: &Path) -> io::Result<()> {
            self.step(|| Disk.create(to))
        }

        fn copy(&self, at: &Path, to: &Path) -> io::Result<()> {
            self.copy_by(at, to, || Disk.copy(at, to))
        }

        fn rename(&self, at: &Path, to: &Path) -> io::Result<()> {
            if self.crosses(at, to) {
                return Err(ErrorKind::CrossesDevices.into());
            }
            self.step(|| Disk.rename(at, to))
        }

        fn remove(&self, at: &Path) -> io::Result<()> {
            self.step(|| Disk.remove(at))
        }
    }

    /// A trash that is a folder, with a note beside each file.
    struct Bin {
        steps: Stops,
        at_once: usize,
        /// The trash keeps where its files were.
        says: bool,
        from: Mutex<BTreeMap<PathBuf, PathBuf>>,
    }

    impl Bin {
        fn new(folder: &Path) -> Bin {
            Bin::stopping(Stops::new(ONE, folder, None, false))
        }

        fn stopping(steps: Stops) -> Bin {
            Bin { steps, at_once: 1, says: true, from: Mutex::default() }
        }

        fn origins(&self) -> std::sync::MutexGuard<'_, BTreeMap<PathBuf, PathBuf>> {
            self.from.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// The trash's note about its file `at`.
        fn note(at: &Path) -> PathBuf {
            at.with_extension("note")
        }

        fn take(&self, from: &Path) -> io::Result<Trashed> {
            let at = self.steps.trash.join(from.file_name().unwrap_or_default());
            let note = Bin::note(&at);
            self.origins().insert(at.clone(), from.to_path_buf());
            self.steps.create(&note)?;
            if self.steps.volumes.across {
                self.steps.copy_by(from, &at, || std::fs::copy(from, &at).map(drop))?;
                self.steps.remove(from)?;
            } else {
                self.steps.rename(from, &at)?;
            }
            Ok(Trashed { from: from.to_path_buf(), at, info: Some(note) })
        }
    }

    impl Trasher for Bin {
        fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>> {
            paths.iter().map(|from| self.take(from).map(Some).map_err(|e| e.to_string())).collect()
        }

        fn at_once(&self) -> usize {
            self.at_once
        }

        fn held(&self) -> Vec<Held> {
            let origins = self.origins();
            let there = origins.iter().filter(|(at, _)| at.exists());
            there.map(|(at, from)| Held { at: at.clone(), info: Some(Bin::note(at)), from: self.says.then(|| from.clone()) }).collect()
        }
    }

    /// What a move did, with its closed record.
    struct Moved {
        moved: usize,
        stayed: Stayed,
        back: Option<Move>,
    }

    /// A move of `paths` with its record in `folder`, from start to end.
    fn move_all(trasher: &dyn Trasher, paths: &[PathBuf], folder: Option<&Path>, stays: &Stays) -> Moved {
        let log = Mutex::new(Log::start(folder, paths, BTreeMap::new()));
        let (moved, stayed) = super::move_all(trasher, paths, &log, stays);
        Moved { moved, stayed, back: Some(locked(&log).close()) }
    }

    fn may_go(_: &Path) -> Option<String> {
        None
    }

    fn opened(taken: Taken) -> Log {
        match taken {
            Taken::Open(log) => *log,
            Taken::Busy => panic!("another window has the move"),
            Taken::Nothing => panic!("there is a move to take back"),
        }
    }

    fn offered(log: &Log) -> Vec<PathBuf> {
        log.entries().into_iter().map(|entry| entry.file.from).collect()
    }

    /// The names of the files in `folder`, each with what it holds.
    fn files(folder: &Path) -> BTreeMap<String, String> {
        let entries = std::fs::read_dir(folder).expect("the folder is there").flatten();
        entries.map(|entry| (entry.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(entry.path()).expect("a file"))).collect()
    }

    fn map(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files.iter().map(|(name, text)| ((*name).to_owned(), (*text).to_owned())).collect()
    }

    #[test]
    fn a_move_that_dies_between_any_two_steps_leaves_each_file_in_its_place_or_for_undo() {
        const FONTS: [(&str, &str); 3] = [("a.ttf", "font a"), ("b.ttf", "the font b"), ("c.ttf", "another font c")];
        // A trash on the fonts' volume gives a file no new time, so its name is enough.
        for (across, says) in [(false, false), (false, true), (true, true)] {
            for (at_once, torn) in [(1, false), (2, false), (1, true), (2, true)] {
                for after in 0.. {
                    let case = format!("across {across}, says {says}, {at_once} at once, torn {torn}, after {after}");
                    let (fonts, bin, data) = (temp_folder("move-dies"), temp_folder("move-dies-bin"), temp_folder("move-dies-data"));
                    let paths = FONTS.map(|(name, _)| fonts.0.join(name));
                    for (path, (_, text)) in paths.iter().zip(FONTS) {
                        std::fs::write(path, text).expect("a file is written");
                    }
                    let steps = Stops::new(Volumes { across, links: true }, &bin.0, Some(after), torn);
                    let trasher = Bin { at_once, says, ..Bin::stopping(steps) };
                    let old = data.0.join(RECORD_FILE);
                    let folder = Record::open(&old, &Listing::new(&trasher)).folder().expect("a folder").to_path_buf();
                    let survived = catch_unwind(AssertUnwindSafe(|| move_all(&trasher, &paths, Some(&folder), &may_go))).is_ok();

                    let in_place: Vec<PathBuf> = paths.iter().filter(|path| path.exists()).cloned().collect();
                    let trash = Listing::new(&trasher);
                    let mut record = Record::open(&old, &trash);
                    if in_place.len() < paths.len() {
                        let mut log = opened(record.take(&trash, None));
                        let away: Vec<PathBuf> = paths.iter().filter(|path| !in_place.contains(path)).cloned().collect();
                        assert_eq!(offered(&log), away, "{case}: Undo offers the files that left and no other");
                        assert_eq!(log.put_back(&Disk), (away.len() as u64, Vec::new()), "{case}: Undo puts them back");
                    } else {
                        assert!(!record.undoable(), "{case}: nothing left, so there is nothing to undo");
                    }
                    assert_eq!(files(&fonts.0), map(&FONTS), "{case}: every font is whole and in its place");
                    if survived {
                        assert!(after > FONTS.len(), "{case}: the move took its steps");
                        break;
                    }
                }
            }
        }
    }

    /// The computer's files, where one change fails as on a full disk or without permission.
    struct Fails {
        steps: Stops,
        at: usize,
        done: AtomicUsize,
    }

    impl Fails {
        fn step(&self, change: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
            if self.done.fetch_add(1, Ordering::SeqCst) == self.at { Err(ErrorKind::StorageFull.into()) } else { change() }
        }
    }

    impl Steps for Fails {
        fn link(&self, at: &Path, to: &Path) -> io::Result<()> {
            self.step(|| self.steps.link(at, to))
        }
        fn create(&self, to: &Path) -> io::Result<()> {
            self.step(|| self.steps.create(to))
        }
        fn copy(&self, at: &Path, to: &Path) -> io::Result<()> {
            self.step(|| self.steps.copy(at, to))
        }
        fn rename(&self, at: &Path, to: &Path) -> io::Result<()> {
            self.step(|| self.steps.rename(at, to))
        }
        fn remove(&self, at: &Path) -> io::Result<()> {
            self.step(|| self.steps.remove(at))
        }
    }

    #[test]
    fn an_undo_with_any_one_step_failing_loses_nothing_and_says_what_it_did() {
        const FONT: &str = "the font";
        const OTHER: &str = "not mine";
        for (across, links) in [(false, true), (false, false), (true, true), (true, false)] {
            for taken in [false, true] {
                for at in 0.. {
                    let case = format!("across {across}, links {links}, taken {taken}, step {at} fails");
                    let (fonts, bin, data) = (temp_folder("undo-fails"), temp_folder("undo-fails-bin"), temp_folder("undo-fails-data"));
                    let path = fonts.0.join("a.ttf");
                    std::fs::write(&path, FONT).expect("a file is written");
                    let volumes = Volumes { across, links };
                    let trasher = Bin::stopping(Stops::new(volumes, &bin.0, None, false));
                    let mut record = Record::open(&data.0.join(RECORD_FILE), &Listing::new(&trasher));
                    let folder = record.folder().expect("a folder").to_path_buf();
                    record.push(move_all(&trasher, std::slice::from_ref(&path), Some(&folder), &may_go).back.expect("a move"));
                    if taken {
                        std::fs::write(&path, OTHER).expect("a file takes the name");
                    }
                    let mut log = opened(record.take(&Listing::new(&trasher), None));
                    let fails = Fails { steps: Stops::new(volumes, &bin.0, None, false), at, done: AtomicUsize::new(0) };
                    let (back, failed) = log.put_back(&fails);
                    // Undo's own copy has a name that starts with a dot.
                    let whole = || files(&fonts.0).iter().filter(|(name, text)| !name.starts_with('.') && *text == FONT).count();
                    assert_eq!(back as usize + failed.len(), 1, "{case}: the file is reported once");
                    assert_eq!(whole(), back as usize, "{case}: it is in the folder when Undo says so, and only then");
                    if back == 0 {
                        assert_eq!(files(&bin.0).get("a.ttf").map(String::as_str), Some(FONT), "{case}: the trash still holds it");
                        assert_eq!(log.put_back(&Stops::new(volumes, &bin.0, None, false)), (1, Vec::new()), "{case}: the next Undo puts it back");
                        assert_eq!(whole(), 1, "{case}: once");
                    }
                    if taken {
                        assert_eq!(std::fs::read_to_string(&path).expect("the other file"), OTHER, "{case}: the file in the way is untouched");
                    }
                    if fails.done.load(Ordering::SeqCst) <= at {
                        break;
                    }
                }
            }
        }
    }

    #[test]
    fn an_undo_that_dies_between_any_two_steps_leaves_one_whole_file_and_goes_on_the_next_time() {
        const FONT: &str = "the font";
        // As long as the font.
        const OTHER: &str = "not mine";
        for (across, links, torn) in
            [(false, true, false), (false, false, false), (true, true, false), (true, true, true), (true, false, false), (true, false, true)]
        {
            for taken in [false, true] {
                for after in 0.. {
                    let case = format!("across {across}, links {links}, torn {torn}, taken {taken}, after {after}");
                    let (fonts, bin, data) = (temp_folder("undo-dies"), temp_folder("undo-dies-bin"), temp_folder("undo-dies-data"));
                    let path = fonts.0.join("a.ttf");
                    std::fs::write(&path, FONT).expect("a file is written");
                    let volumes = Volumes { across, links };
                    let trasher = Bin::stopping(Stops::new(volumes, &bin.0, None, false));
                    let old = data.0.join(RECORD_FILE);
                    let mut record = Record::open(&old, &Listing::new(&trasher));
                    let folder = record.folder().expect("a folder").to_path_buf();
                    record.push(move_all(&trasher, std::slice::from_ref(&path), Some(&folder), &may_go).back.expect("a move"));
                    if taken {
                        std::fs::write(&path, OTHER).expect("a file takes the name");
                    }
                    let mut log = opened(record.take(&Listing::new(&trasher), None));
                    let steps = Stops::new(volumes, &bin.0, Some(after), torn);
                    let survived = catch_unwind(AssertUnwindSafe(move || log.put_back(&steps))).is_ok();

                    // The next session.
                    let mut record = Record::open(&old, &Listing::new(&trasher));
                    let in_way = if taken { map(&[("a.ttf", OTHER)]) } else { BTreeMap::new() };
                    let back = if taken { map(&[("a.ttf", OTHER), ("a 2.ttf", FONT)]) } else { map(&[("a.ttf", FONT)]) };
                    if record.undoable() {
                        assert!(!survived, "{case}: a finished Undo is off the record");
                        assert_eq!(files(&fonts.0), in_way, "{case}: the folder has no part of the font, and no second one");
                        assert_eq!(files(&bin.0), map(&[("a.note", ""), ("a.ttf", FONT)]), "{case}: the trash still holds the font");
                        let (count, failed) = opened(record.take(&Listing::new(&trasher), None)).put_back(&Disk);
                        assert_eq!((count, failed), (1, Vec::new()), "{case}: Undo puts it back this time");
                    }
                    assert_eq!(files(&fonts.0), back, "{case}: the font is back once");
                    assert!(files(&bin.0).is_empty(), "{case}: the trash let go of it: {:?}", files(&bin.0));
                    if survived {
                        assert!(after > 0, "{case}: the Undo took its steps");
                        break;
                    }
                }
            }
        }
    }

    #[test]
    fn an_undo_cut_short_beside_a_file_that_is_gone_since_makes_no_second_copy() {
        let (fonts, bin, data) = (temp_folder("undo-gap"), temp_folder("undo-gap-bin"), temp_folder("undo-gap-data"));
        let path = fonts.0.join("a.ttf");
        std::fs::write(&path, "the font").expect("a file is written");
        let trasher = Bin::new(&bin.0);
        let old = data.0.join(RECORD_FILE);
        let mut record = Record::open(&old, &Listing::new(&trasher));
        let folder = record.folder().expect("a folder").to_path_buf();
        record.push(move_all(&trasher, std::slice::from_ref(&path), Some(&folder), &may_go).back.expect("a move"));
        std::fs::write(&path, "not mine").expect("a file takes the name");
        let mut log = opened(record.take(&Listing::new(&trasher), None));
        // It dies after the link, before the trash copy goes.
        let steps = Stops::new(ONE, &bin.0, Some(1), false);
        assert!(catch_unwind(AssertUnwindSafe(move || log.put_back(&steps))).is_err(), "the Undo died");
        std::fs::remove_file(&path).expect("the file in the way goes");
        let mut record = Record::open(&old, &Listing::new(&trasher));
        if let Taken::Open(mut log) = record.take(&Listing::new(&trasher), None) {
            log.put_back(&Disk);
        }
        assert_eq!(files(&fonts.0), map(&[("a 2.ttf", "the font")]), "the font is back once");
    }

    #[test]
    fn moves_whose_trash_is_away_stay_on_the_record_for_when_it_is_back() {
        let (fonts, bin, data) = (temp_folder("trash-unplugged"), temp_folder("trash-unplugged-bin"), temp_folder("trash-unplugged-data"));
        let trasher = Bin::new(&bin.0);
        let (old, trash) = (data.0.join(RECORD_FILE), Listing::new(&trasher));
        let mut record = Record::open(&old, &trash);
        let folder = record.folder().expect("a folder").to_path_buf();
        for n in 0..30 {
            let path = fonts.0.join(format!("{n}.ttf"));
            std::fs::write(&path, "font").expect("a file is written");
            record.push(move_all(&trasher, &[path], Some(&folder), &may_go).back.expect("a move"));
        }
        let away = bin.0.with_extension("away");
        std::fs::rename(&bin.0, &away).expect("the trash goes away");
        let unplugged = Record::open(&old, &Listing::new(&trasher)).names().len();
        std::fs::rename(&away, &bin.0).expect("the trash is back");
        assert_eq!(unplugged, 30, "no move is forgotten");
        assert!(Record::open(&old, &Listing::new(&trasher)).undoable(), "and Undo reaches them again");
    }

    #[test]
    fn a_file_the_system_starts_to_use_while_the_move_runs_stays_and_undo_leaves_it_alone() {
        let (fonts, bin, data) = (temp_folder("trash-in-use"), temp_folder("trash-in-use-bin"), temp_folder("trash-in-use-data"));
        let paths = ["a.ttf", "b.ttf"].map(|name| fonts.0.join(name));
        for path in &paths {
            std::fs::write(path, "font").expect("a file is written");
        }
        let trasher = Bin::new(&bin.0);
        let trash = Listing::new(&trasher);
        let mut record = Record::open(&data.0.join(RECORD_FILE), &trash);
        let folder = record.folder().expect("a folder").to_path_buf();
        let [first, second] = paths.clone();
        let stays = move |path: &Path| (path == second && !first.exists()).then(|| "in use".to_owned());
        let moved = move_all(&trasher, &paths, Some(&folder), &stays);
        assert_eq!((moved.moved, moved.stayed), (1, vec![(paths[1].clone(), "in use".to_owned())]));
        assert!(paths[1].exists(), "the file in use stays");
        assert_eq!(offered(&opened(record.take(&trash, None))), paths[..1], "Undo has the other one");
    }

    #[test]
    fn a_file_that_took_the_place_of_a_font_version_0_1_0_moved_is_not_put_back_as_the_font() {
        for other in [false, true] {
            let (fonts, bin, data) = (temp_folder("trash-old"), temp_folder("trash-old-bin"), temp_folder("trash-old-data"));
            let (font, elsewhere) = (fonts.0.join("a.ttf"), fonts.0.join("Elsewhere/a.ttf"));
            std::fs::create_dir_all(fonts.0.join("Elsewhere")).expect("the folder is made");
            let trasher = Bin::new(&bin.0);
            let moved = if other { &elsewhere } else { &font };
            std::fs::write(moved, "font").expect("a file is written");
            let at = trasher.take(moved).expect("the file goes to the trash").at;
            let old = data.0.join(RECORD_FILE);
            std::fs::write(&old, serde_json::json!([[{ "from": font, "at": at }]]).to_string()).expect("the record is written");
            assert_eq!(Record::open(&old, &Listing::new(&trasher)).undoable(), !other, "another file is there: {other}");
        }
    }

    #[test]
    fn each_window_sees_what_the_other_moved_and_took_back() {
        let (fonts, bin, data) = (temp_folder("trash-windows"), temp_folder("trash-windows-bin"), temp_folder("trash-windows-data"));
        let path = fonts.0.join("a.ttf");
        std::fs::write(&path, "font").expect("a file is written");
        let trasher = Bin::new(&bin.0);
        let (old, trash) = (data.0.join(RECORD_FILE), Listing::new(&trasher));
        let (mut one, mut two) = (Record::open(&old, &trash), Record::open(&old, &trash));
        let folder = one.folder().expect("a folder").to_path_buf();
        one.push(move_all(&trasher, std::slice::from_ref(&path), Some(&folder), &may_go).back.expect("a move"));
        assert!(!two.undoable(), "the other window has not looked yet");
        two.read(&Listing::unlisted());
        assert!(two.undoable(), "a look finds the move of the first window");

        let name = two.names().pop().expect("the move");
        let mut log = opened(two.take(&trash, None));
        assert!(matches!(one.take(&trash, Some(&name)), Taken::Busy), "the first window hears that the other has it");
        assert_eq!(log.put_back(&Disk), (1, Vec::new()));
        two.put(log, false);
        assert!(matches!(one.take(&trash, Some(&name)), Taken::Nothing), "and then that it is done");
        assert!(!one.undoable(), "so it offers the move no more");
    }

    #[test]
    fn every_move_the_trash_still_holds_stays_on_the_record_and_empty_files_do_not_pile_up() {
        let (fonts, bin, data) = (temp_folder("trash-many"), temp_folder("trash-many-bin"), temp_folder("trash-many-data"));
        let trasher = Bin::new(&bin.0);
        let (old, trash) = (data.0.join(RECORD_FILE), Listing::new(&trasher));
        let mut record = Record::open(&old, &trash);
        let folder = record.folder().expect("a folder").to_path_buf();
        std::fs::create_dir_all(&folder).expect("the record's folder is made");
        for n in 0..60 {
            std::fs::write(folder.join(format!("{n:014}.jsonl")), "").expect("a file without a line");
        }
        for n in 0..30 {
            let path = fonts.0.join(format!("{n}.ttf"));
            std::fs::write(&path, "font").expect("a file is written");
            record.push(move_all(&trasher, &[path], Some(&folder), &may_go).back.expect("a move"));
        }
        let mut record = Record::open(&old, &trash);
        assert_eq!(record.names().len(), 30, "every move can be taken back");
        assert!(std::fs::read_dir(&folder).expect("the record").count() < 60, "old files without a line are gone");
        for _ in 0..30 {
            let mut log = opened(record.take(&trash, None));
            assert_eq!(log.put_back(&Disk), (1, Vec::new()));
            record.put(log, false);
        }
        assert_eq!(files(&fonts.0).len(), 30, "and is");
    }

    #[test]
    fn a_file_that_moved_as_the_app_died_is_found_in_the_trash_and_the_files_after_it_are_not_offered() {
        let (fonts, bin, data) = (temp_folder("trash-died"), temp_folder("trash-died-bin"), temp_folder("trash-died-data"));
        let paths = ["a.ttf", "b.ttf", "c.ttf"].map(|name| fonts.0.join(name));
        for path in &paths {
            std::fs::write(path, path.to_string_lossy().as_bytes()).expect("a file is written");
        }
        // The note and the move of each of two files.
        let trasher = Bin::stopping(Stops::new(ONE, &bin.0, Some(4), false));
        let (old, trash) = (data.0.join(RECORD_FILE), Listing::new(&trasher));
        let folder = Record::open(&old, &trash).folder().expect("a folder").to_path_buf();
        let died = catch_unwind(AssertUnwindSafe(|| move_all(&trasher, &paths, Some(&folder), &may_go)));
        assert!(died.is_err(), "the move died");

        let mut record = Record::open(&old, &trash);
        let log = opened(record.take(&trash, None));
        assert_eq!(offered(&log), paths[..2], "the file reported and the one found, not the one that never moved");
    }

    #[test]
    fn undo_takes_back_a_move_of_this_session_whose_record_file_holds_no_whole_line() {
        for left in ["", "\n{\"moving\":{\"fr"] {
            let (fonts, bin, data) = (temp_folder("trash-full"), temp_folder("trash-full-bin"), temp_folder("trash-full-data"));
            let path = fonts.0.join("a.ttf");
            std::fs::write(&path, "font").expect("a file is written");
            let trasher = Bin::new(&bin.0);
            let trash = Listing::new(&trasher);
            let mut record = Record::open(&data.0.join(RECORD_FILE), &trash);
            let folder = record.folder().expect("a folder").to_path_buf();
            let mut back = move_all(&trasher, std::slice::from_ref(&path), Some(&folder), &may_go).back.expect("a move");
            // What a full disk leaves: the file, without a whole line.
            for entry in std::fs::read_dir(&folder).expect("the record").flatten() {
                std::fs::write(entry.path(), left).expect("the lines are lost");
            }
            back.unsaved = Some("no space left".into());
            record.push(back);
            assert!(record.undoable(), "Undo is offered");
            let mut log = opened(record.take(&trash, None));
            assert_eq!(log.put_back(&Disk), (1, Vec::new()), "Undo has the move from this session");
            assert_eq!(files(&fonts.0), map(&[("a.ttf", "font")]), "and puts its file back");
        }
    }

    #[test]
    fn the_fonts_a_move_turned_off_are_on_the_record_until_their_file_is_in_the_trash_or_they_are_settled() {
        let (fonts, bin, data) = (temp_folder("trash-off"), temp_folder("trash-off-bin"), temp_folder("trash-off-data"));
        let paths = ["a.ttf", "b.ttf"].map(|name| fonts.0.join(name));
        for path in &paths {
            std::fs::write(path, "font").expect("a file is written");
        }
        let trasher = Bin::new(&bin.0);
        let (old, trash) = (data.0.join(RECORD_FILE), Listing::new(&trasher));
        let folder = Record::open(&old, &trash).folder().expect("a folder").to_path_buf();
        let [one, two] = [FaceId(1), FaceId(2)];
        let off = BTreeMap::from([(paths[0].clone(), BTreeSet::from([one])), (paths[1].clone(), BTreeSet::from([one, two]))]);
        let mut log = Log::start(Some(&folder), &paths, off);
        log.trashed(trasher.take(&paths[0]).expect("the file goes to the trash"));
        // The app dies here.
        drop(log);

        let listed = |record: &Record| record.off().map(|(path, face, _)| (path.to_path_buf(), face)).collect::<Vec<_>>();
        let mut record = Record::open(&old, &trash);
        assert_eq!(listed(&record), [(paths[1].clone(), one), (paths[1].clone(), two)], "the fonts of the file that never left");
        assert!(record.settled(&BTreeSet::from([one])), "no other window has the record open");
        assert_eq!(listed(&Record::open(&old, &trash)), [(paths[1].clone(), two)], "the next session hears of it");
        assert!(record.settled(&BTreeSet::from([two])));
        let mut record = Record::open(&old, &trash);
        assert!(listed(&record).is_empty(), "and that nothing is left to turn on");
        assert_eq!(offered(&opened(record.take(&trash, None))), paths[..1], "Undo still has the file that moved");
    }

    #[test]
    fn fonts_deactivated_without_a_window_are_off_the_record_and_undo_stays() {
        let (fonts, bin, data) = (temp_folder("trash-all-off"), temp_folder("trash-all-off-bin"), temp_folder("trash-all-off-data"));
        assert!(leave_all_off(&data.0), "there is no record");
        let paths = ["a.ttf", "b.ttf"].map(|name| fonts.0.join(name));
        for path in &paths {
            std::fs::write(path, "font").expect("a file is written");
        }
        let trasher = Bin::new(&bin.0);
        let (old, trash) = (data.0.join(RECORD_FILE), Listing::new(&trasher));
        let folder = Record::open(&old, &trash).folder().expect("a folder").to_path_buf();
        // A move that went halfway, and a deletion.
        let off = |path: &PathBuf, face: u128| BTreeMap::from([(path.clone(), BTreeSet::from([FaceId(face)]))]);
        let mut log = Log::start(Some(&folder), &paths, off(&paths[1], 1));
        log.trashed(trasher.take(&paths[0]).expect("the file goes to the trash"));
        let deletion = Log::start(Some(&folder), &[], off(&paths[1], 2));
        assert!(!leave_all_off(&data.0), "another process has them open");
        drop((log, deletion));

        assert!(leave_all_off(&data.0), "the record can be written");
        let mut record = Record::open(&old, &trash);
        assert_eq!(record.off().count(), 0, "nothing is left to turn on");
        assert_eq!(offered(&opened(record.take(&trash, None))), paths[..1], "Undo still has the file that moved");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_behind_a_registered_link_is_used_and_a_link_to_a_registered_file_is_not() {
        use std::os::unix::fs::symlink;

        let folder = temp_folder("trash-behind");
        let at = |name: &str| folder.0.join(name);
        std::fs::write(at("font"), "font").expect("a file is written");
        std::fs::create_dir(at("real")).expect("the folder is made");
        std::fs::write(at("real/other"), "other").expect("a file is written");
        for (to, link) in [("font", "link"), ("link", "far"), ("real", "folder"), ("font", "beside")] {
            symlink(at(to), at(link)).expect("a link is made");
        }
        let behind = behind(&[at("far"), at("folder/other"), at("gone/file")]);
        let used = |name: &str| place(&at(name)).is_some_and(|place| behind.contains(&place));
        let names = ["far", "link", "font", "real/other", "folder/other", "beside"];
        assert_eq!(names.map(used), [true, true, true, true, true, false]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_whose_name_is_not_text_is_on_the_record() {
        use std::os::unix::ffi::OsStrExt as _;

        let (fonts, bin, data) = (temp_folder("trash-bytes"), temp_folder("trash-bytes-bin"), temp_folder("trash-bytes-data"));
        let path = fonts.0.join(std::ffi::OsStr::from_bytes(b"f\xff.ttf"));
        std::fs::write(&path, "font").expect("a file is written");
        let trasher = Bin::new(&bin.0);
        let (old, trash) = (data.0.join(RECORD_FILE), Listing::new(&trasher));
        let folder = Record::open(&old, &trash).folder().expect("a folder").to_path_buf();
        let moved = move_all(&trasher, std::slice::from_ref(&path), Some(&folder), &may_go);
        assert_eq!((moved.moved, moved.stayed), (1, Vec::new()));

        assert_eq!(offered(&opened(Record::open(&old, &trash).take(&trash, None))), [path]);
    }
}
