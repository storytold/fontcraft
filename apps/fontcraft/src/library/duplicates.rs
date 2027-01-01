//! Settings › Duplicates: the fonts that are in the library's folders in more than one file, exact
//! copies ([`duplicates`]) and different versions of a style ([`versions`]), and deleting the files
//! the user ticks. Fonts installed on the computer are not listed and never deleted. Active fonts in
//! the ticked files are deactivated first, so the system lets go of the files, and activated again
//! from an exact copy that stays, if one does, once the library has read the change.
//!
//! A file is deleted only if the user ticked that very file and it is as the library read it, a
//! copy of every font in it, or another version of it in the library's folders, stays that is as the
//! library read it too, it is not installed on the computer (a system font folder can be a library
//! folder too), and activation doesn't have it registered, itself or through a link, which it has to
//! be able to tell ([`Library::file_in_use`], [`trash::Used`]). A file on its way to the trash is no
//! copy that stays, nor is the deleted file
//! itself under another path, nor one whose fonts can't all be checked and found whole, unless it is
//! the same as the deleted file byte for byte: the copy that stays is read before the deletion
//! ([`keeps_fonts_of`]). After that read both files are looked at once more, the deleted one last
//! ([`why_it_stays`]). The move to the trash can wait its turn, so the copies that stay are looked
//! at again as it starts ([`no_longer_kept`]). A file that stays is named with the reason.
//!
//! The fonts deactivated for a deletion are on the record of the moves to the trash first
//! ([`Library::turn_off_for_deletion`]), so they are activated again in the next session when the app
//! closes or dies before that.
//!
//! The files go to the system's trash ([`trash::move_duplicates`]), and Undo puts them back.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read as _};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use craft::ui::contract::{Politeness, announce};
use craft_font_activation::FaceState;
use craft_font_library::{
    Check, FaceCopy, FaceFlags, FaceId, FaceRecord, FamilyKey, FileEntry, FileKey, Grouping, Issue, Snapshot, Stamp, WebFont, check, font_bytes,
};

use super::import::STAGING;
use super::{Library, trash};
use crate::words::LibraryWords;

/// The id of the Duplicates page in the Settings window.
pub(crate) const PAGE: &str = "duplicates";

/// The most links followed from a file to the one it leads to.
const MAX_LINKS: usize = 40;

/// The most fonts a line names; an ellipsis stands for the rest.
const NAMES: usize = 20;

/// One copy of a font: its file and the file's stamp as the library read it, and its modification
/// time in seconds since 1970.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub modified: Option<i64>,
    /// The library found the file damaged as it read it.
    pub damaged: bool,
    /// The font's version as the file names it.
    pub version: Option<String>,
}

/// The two groups the Duplicates page lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    /// The files that hold the very same font.
    Copies,
    /// The files that hold different fonts of one style.
    Versions,
}

/// The one file of each font that ticking all the others leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    Oldest,
    Newest,
    Largest,
    Smallest,
}

/// A font in more than one file of the library's folders, its copies oldest first; or a style in
/// more than one version, with the files of each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Duplicate {
    pub id: FaceId,
    pub name: String,
    pub copies: Vec<Copy>,
}

/// What the last deletion did, until the page is left or another one starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// How many files were deleted.
    pub deleted: usize,
    /// Each file that stayed, with the reason.
    pub failed: Vec<(PathBuf, String)>,
    /// Why nothing was deleted, when the deletion was refused.
    pub refused: Option<String>,
    /// The deletion's move on the record, which the page's Undo takes back; `None` when no file
    /// moved.
    pub undo: Option<String>,
}

/// The files ticked for deletion. Copying them is cheap, and each change gives them another
/// `revision`, so what is worked out from them is kept until then.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ticks {
    files: Arc<BTreeSet<PathBuf>>,
    revision: u64,
}

impl Ticks {
    /// Ticks `files` alone.
    pub(crate) fn set(&mut self, files: BTreeSet<PathBuf>) {
        **self = files;
    }
}

impl Deref for Ticks {
    type Target = BTreeSet<PathBuf>;

    fn deref(&self) -> &BTreeSet<PathBuf> {
        &self.files
    }
}

impl DerefMut for Ticks {
    fn deref_mut(&mut self) -> &mut BTreeSet<PathBuf> {
        self.revision += 1;
        Arc::make_mut(&mut self.files)
    }
}

/// The ticked copies, the deletion under way and the last one's outcome.
#[derive(Default)]
pub struct State {
    /// The files ticked for deletion, each as the library listed it when it was ticked
    /// ([`State::follow`]).
    pub(crate) ticked: Ticks,
    /// The ticks' revision and the list they were last compared with.
    checked: Option<(u64, Arc<Vec<Duplicate>>)>,
    /// The fonts whose last copy is ticked, and what they were worked out from: the ticks, the
    /// snapshot, and the files on their way to the trash.
    lost: RefCell<Option<(LostKey, Arc<Vec<String>>)>>,
    /// The confirmation is open.
    pub(crate) confirming: bool,
    /// The lists of the copies and of the versions, the generation of the snapshot they were worked
    /// out from, and the files left out of them, which are on their way to the trash.
    listed: Option<(u64, BTreeSet<PathBuf>, Lists)>,
    /// Files whose fonts are being deactivated before they are deleted, as the library had read
    /// them when that was confirmed, and those fonts.
    waiting: Option<(Vec<FileKey>, Vec<FaceId>)>,
    moving: Option<Moving>,
    /// The deleted files: once the library no longer lists them ([`awaited`]), the fonts deactivated
    /// for the deletion are activated again.
    reactivate: Option<Vec<FileKey>>,
    pub(crate) outcome: Option<Outcome>,
    /// Runs as a copy that stays was read, for tests of what other programs do meanwhile.
    #[cfg(test)]
    pub(super) during_read: Option<Box<dyn Fn()>>,
}

/// The list of the copies and that of the versions.
pub(crate) type Lists = [Arc<Vec<Duplicate>>; 2];

/// The files of a deletion on their way to the trash.
struct Moving {
    files: Vec<FileKey>,
    /// Those that were kept back, with the reason.
    failed: Vec<(PathBuf, String)>,
    /// Fonts were deactivated for the deletion.
    turned_off: bool,
}

/// The ticks' revision, the snapshot's generation and the files on their way to the trash.
type LostKey = (u64, u64, BTreeSet<PathBuf>);

impl State {
    /// Whether the list was worked out since the library opened.
    #[cfg(test)]
    pub(super) fn was_listed(&self) -> bool {
        self.listed.is_some()
    }

    /// A deletion is under way: its fonts are being deactivated, or activated again.
    pub(crate) fn busy(&self) -> bool {
        self.waiting.is_some() || self.moving.is_some() || self.reactivate.is_some()
    }

    /// Unticks the files the library read again or no longer has: `before` is the library the
    /// ticks were set in, `now` the one shown from here on.
    pub(super) fn follow(&mut self, before: &Snapshot, now: &Snapshot) {
        if before.generation != now.generation && !self.ticked.is_empty() {
            self.ticked.retain(|path| library_file(before, path).map(|file| &file.key) == library_file(now, path).map(|file| &file.key));
        }
    }
}

/// The file at `path` in the library's folders, as `snapshot` has it.
fn library_file<'s>(snapshot: &'s Snapshot, path: &Path) -> Option<&'s FileEntry> {
    let at = snapshot.files.binary_search_by(|file| file.key.path.as_path().cmp(path)).ok()?;
    let in_folders = snapshot.file_origin(u32::try_from(at).ok()?).is_none();
    snapshot.files.get(at).filter(|_| in_folders).map(|file| &**file)
}

/// The library-folder files of `face`'s copies, the hidden ones included.
fn files_of(snapshot: &Snapshot, face: &FaceRecord) -> Vec<(FaceCopy, PathBuf)> {
    let mut files: Vec<(FaceCopy, PathBuf)> = Vec::new();
    for &copy in snapshot.copies(face).iter().chain(snapshot.hidden_copies(face)) {
        if snapshot.file_origin(copy.file).is_some() {
            continue;
        }
        if let Some((file, _)) = snapshot.scanned(copy)
            && !files.iter().any(|(_, path)| *path == file.key.path)
        {
            files.push((copy, file.key.path.clone()));
        }
    }
    files
}

/// The name a face goes by: its family's name and its style, which an entry of one style has in its name.
pub(super) fn face_name(snapshot: &Snapshot, face: &FaceRecord) -> String {
    match snapshot.family_of(face) {
        Some(family) if snapshot.grouping == Grouping::Styles => family.name.to_string(),
        Some(family) => format!("{} {}", family.name, face.style),
        None => face.style.to_string(),
    }
}

/// The fonts in more than one file of the library's folders that is not `leaving` them, by name, each
/// with its copies oldest first.
pub fn duplicates(snapshot: &Snapshot, leaving: &BTreeSet<PathBuf>) -> Vec<Duplicate> {
    let mut list: Vec<Duplicate> = snapshot
        .faces
        .iter()
        .filter_map(|face| {
            let mut files = files_of(snapshot, face);
            files.retain(|(_, path)| !leaving.contains(path));
            if files.len() < 2 {
                return None;
            }
            let mut copies: Vec<Copy> = files.into_iter().filter_map(|(copy, path)| copy_at(snapshot, copy, path)).collect();
            oldest_first(&mut copies);
            Some(Duplicate { id: face.id, name: face_name(snapshot, face), copies })
        })
        .collect();
    by_name(&mut list);
    list
}

/// What the versions of one style of a family share: the style's name, the weight, the width and
/// the slant.
type Style<'f> = (&'f str, u16, u16, bool);

/// The style of `face` ([`Style`]).
fn style_of(face: &FaceRecord) -> Style<'_> {
    (&face.style, face.weight, face.width, face.flags.contains(FaceFlags::ITALIC))
}

/// The styles of which the library's folders hold different versions, fonts of one family and style
/// ([`style_of`]) that are not the same, by name, each with all its files that are not `leaving` the
/// folders, the oldest version first.
pub fn versions(snapshot: &Snapshot, leaving: &BTreeSet<PathBuf>) -> Vec<Duplicate> {
    let mut styles: HashMap<(&FamilyKey, Style<'_>), Vec<&FaceRecord>> = HashMap::new();
    for face in &snapshot.faces {
        if let Some(family) = snapshot.family_of(face) {
            styles.entry((&family.key, style_of(face))).or_default().push(face);
        }
    }
    let list = styles.into_values().filter(|faces| faces.len() > 1).filter_map(|faces| {
        // Each file with its fonts of the style: a variable font can hold two.
        let mut files: BTreeMap<PathBuf, (Copy, BTreeSet<FaceId>)> = BTreeMap::new();
        for face in &faces {
            for (copy, path) in files_of(snapshot, face).into_iter().filter(|(_, path)| !leaving.contains(path)) {
                if let Some((_, held)) = files.get_mut(&path) {
                    held.insert(face.id);
                } else if let Some(copy) = copy_at(snapshot, copy, path.clone()) {
                    files.insert(path, (copy, BTreeSet::from([face.id])));
                }
            }
        }
        let held: BTreeSet<&BTreeSet<FaceId>> = files.values().map(|(_, held)| held).collect();
        let first = faces.first().filter(|_| held.len() > 1)?;
        let mut copies: Vec<Copy> = files.into_values().map(|(copy, _)| copy).collect();
        oldest_first(&mut copies);
        Some(Duplicate { id: first.id, name: face_name(snapshot, first), copies })
    });
    let mut list: Vec<Duplicate> = list.collect();
    by_name(&mut list);
    list
}

/// The `copy` of a font in the file at `path`.
fn copy_at(snapshot: &Snapshot, copy: FaceCopy, path: PathBuf) -> Option<Copy> {
    let (file, scanned) = snapshot.scanned(copy)?;
    let modified = file.key.stamp.modified.and_then(|nanos| i64::try_from(nanos.div_euclid(1_000_000_000)).ok());
    Some(Copy { path, stamp: file.key.stamp, modified, damaged: damaged(file), version: scanned.version.clone() })
}

/// Sorts `list` by name, and entries of one name by their fonts' ids, so the order is the same
/// each time.
fn by_name(list: &mut [Duplicate]) {
    list.sort_by_cached_key(|duplicate| (duplicate.name.to_lowercase(), duplicate.name.clone(), duplicate.id));
}

/// Sorts `copies` by their fonts' versions, when each names one, then by when the files last changed.
fn oldest_first(copies: &mut [Copy]) {
    let version = |copy: &Copy| copy.version.as_deref().and_then(version_of);
    let named = copies.iter().all(|copy| version(copy).is_some());
    copies.sort_by_cached_key(|copy| (version(copy).filter(|_| named), copy.modified.unwrap_or(i64::MAX), copy.path.clone()));
}

/// The number in a font's version text, such as "Version 2.010; build 7": what is before the point,
/// and what is after it in millionths, as 2.1 is later than 2.010.
fn version_of(text: &str) -> Option<(u32, u32)> {
    let number = text.get(text.find(|c: char| c.is_ascii_digit())?..)?;
    let digits = |text: &str| text.chars().take_while(char::is_ascii_digit).collect::<String>();
    let whole = digits(number);
    let part = number.get(whole.len()..).and_then(|rest| rest.strip_prefix('.')).map(digits).unwrap_or_default();
    let part: String = part.chars().chain(std::iter::repeat('0')).take(6).collect();
    Some((whole.parse().ok()?, part.parse().ok()?))
}

/// Whether the file at `path` is on disk with the stamp `read`, the one the library read it with.
fn unchanged(path: &Path, read: Stamp) -> bool {
    Stamp::at(path) == Some(read)
}

/// Whether the library found `file` damaged.
fn damaged(file: &FileEntry) -> bool {
    file.check.as_ref().is_some_and(Check::is_damaged)
}

/// Every copy of `list` that is on disk as the library read it, but the one of each font that `keep`
/// names, of those that are and aren't damaged, or of all when all are: a file that some font keeps
/// so stays unticked. Of files of one size the oldest is kept. A copy whose file is gone, in a folder
/// that was deleted, renamed or unplugged, or has changed is neither ticked nor kept.
pub fn all_but(list: &[Duplicate], keep: Keep) -> BTreeSet<PathBuf> {
    let present: Vec<Vec<&Copy>> =
        list.iter().map(|duplicate| duplicate.copies.iter().filter(|copy| unchanged(&copy.path, copy.stamp)).collect()).collect();
    let pick = |copies: &Vec<&Copy>| {
        let whole = copies.iter().any(|copy| !copy.damaged);
        let mut of = copies.iter().filter(|copy| !(whole && copy.damaged));
        let picked = match keep {
            Keep::Oldest => of.next(),
            Keep::Newest => of.next_back(),
            Keep::Largest => of.min_by_key(|copy| Reverse(copy.stamp.len)),
            Keep::Smallest => of.min_by_key(|copy| copy.stamp.len),
        };
        picked.map(|copy| copy.path.clone())
    };
    let kept: BTreeSet<PathBuf> = present.iter().filter_map(pick).collect();
    present.iter().flatten().map(|copy| copy.path.clone()).filter(|path| !kept.contains(path)).collect()
}

/// `face` and the other versions of its style: the fonts of its family of that style ([`style_of`]).
fn versions_of<'s>(snapshot: &'s Snapshot, face: &'s FaceRecord) -> impl Iterator<Item = &'s FaceRecord> {
    let family = snapshot.family_of(face).map(|family| snapshot.faces_of(family)).unwrap_or_default();
    std::iter::once(face).chain(family.iter().filter(move |other| other.id != face.id && style_of(other) == style_of(face)))
}

/// Whether a file that stays, as `stays` says, has the very font `face` of `file`; with
/// `in_folders`, only a file of the library's folders counts, not an installed one. One known to be
/// damaged doesn't count beside one that isn't.
fn has_copy(snapshot: &Snapshot, face: &FaceRecord, file: &FileEntry, in_folders: bool, stays: &dyn Fn(&FileKey) -> bool) -> bool {
    let counts = |copy: &FileEntry| !damaged(copy) || damaged(file);
    let mut copies = snapshot.copies(face).iter().chain(snapshot.hidden_copies(face));
    copies.any(|&copy| {
        (!in_folders || snapshot.file_origin(copy.file).is_none())
            && snapshot.scanned(copy).is_some_and(|(other, _)| counts(other) && stays(&other.key))
    })
}

/// The fonts of `file` of which no file that stays, as `stays` says, has an exact copy.
fn without_copy<'s>(snapshot: &'s Snapshot, file: &'s FileEntry, stays: &'s dyn Fn(&FileKey) -> bool) -> impl Iterator<Item = &'s FaceRecord> {
    let faces = file.faces.iter().filter_map(|face| snapshot.face(face.id));
    faces.filter(move |face| !has_copy(snapshot, face, file, false, stays))
}

/// The names of the fonts in `file` of which no file that stays, as `stays` says, has a copy
/// ([`has_copy`]), and no file of the library's folders another version.
fn last_in(snapshot: &Snapshot, file: &FileEntry, stays: &dyn Fn(&FileKey) -> bool) -> Vec<String> {
    let mut names = Vec::new();
    for scanned in &file.faces {
        let Some(face) = snapshot.face(scanned.id) else {
            names.push(format!("{} {}", scanned.family, scanned.style));
            continue;
        };
        // Another version stands in only from the library's folders, which the page lists.
        if !versions_of(snapshot, face).any(|version| has_copy(snapshot, version, file, version.id != face.id, stays)) {
            names.push(face_name(snapshot, face));
        }
    }
    names
}

/// The names of the fonts in the files `going` of which no copy or other version stays, as `stays`
/// says ([`last_in`]), by name.
fn lost(snapshot: &Snapshot, going: &BTreeSet<PathBuf>, stays: &dyn Fn(&FileKey) -> bool) -> Vec<String> {
    let files = going.iter().filter_map(|path| library_file(snapshot, path));
    let names: BTreeSet<String> = files.flat_map(|file| last_in(snapshot, file, stays)).collect();
    names.into_iter().collect()
}

/// Where the file or link at `path` itself is, the links among its folders followed.
pub(super) fn place(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

/// The [`place`] of the file or link at `path` and, for a link, of each one it leads through and of
/// the file at its end; `None` when that can't be told.
pub(super) fn trail(path: &Path) -> Option<Vec<PathBuf>> {
    let mut at = path.to_path_buf();
    let mut places = Vec::new();
    for _ in 0..MAX_LINKS {
        let here = place(&at)?;
        let to = std::fs::read_link(&here);
        let next = to.map(|to| here.parent().map_or_else(|| to.clone(), |folder| folder.join(&to)));
        places.push(here);
        match next {
            Ok(next) => at = next,
            Err(_) => return Some(places),
        }
    }
    None
}

/// Whether `path` is, or leads through links to, a file or link at one of `places` ([`place`]):
/// without those it can't be read.
fn needs(path: &Path, places: &BTreeSet<PathBuf>) -> bool {
    trail(path).is_none_or(|trail| trail.iter().any(|here| places.contains(here)))
}

/// Tells whether a file, an installed one too, is still there as the library read it once the files
/// `going` are deleted: it is not one of them, nor a link to one, and is unchanged. Whether it is a
/// whole font is for [`keeps_fonts_of`] to say.
fn stays_without(going: &BTreeSet<PathBuf>) -> impl Fn(&FileKey) -> bool {
    let places: BTreeSet<PathBuf> = going.iter().filter_map(|path| place(path)).collect();
    move |key| !going.contains(&key.path) && unchanged(&key.path, key.stamp) && !needs(&key.path, &places)
}

/// Whether the file at `kept`, read now, keeps the fonts of the one at `going` once that is deleted: it
/// is another file, and the same byte for byte or, when the library lists `all` the fonts of `going`,
/// one whose fonts are all checked and whole.
fn keeps_fonts_of(kept: &Path, going: &Path, all: bool) -> io::Result<bool> {
    let sound = |font: Vec<u8>| {
        // `check` looks at no font past these.
        let checked = fonts_in(&font).is_some_and(|fonts| fonts <= check::MAX_FACES);
        let found = check(&font);
        checked && !found.is_damaged() && !found.issues().iter().any(|issue| matches!(issue, Issue::ChecksumMismatch(_)))
    };
    if is_same_file(kept, going)? {
        return Ok(false);
    }
    if all && font_bytes(kept).is_ok_and(sound) {
        return Ok(true);
    }
    let content = content(kept)?;
    Ok(!content.is_empty() && content == self::content(going)?)
}

/// How many fonts the plain font or collection that starts with the bytes `font` holds; `None` when
/// it is neither, such as a suitcase.
fn fonts_in(font: &[u8]) -> Option<usize> {
    match font.get(..4)? {
        b"ttcf" => usize::try_from(u32::from_be_bytes(font.get(8..12)?.try_into().ok()?)).ok(),
        b"\0\x01\0\0" | b"OTTO" | b"true" | b"typ1" => Some(1),
        _ => None,
    }
}

/// Whether the library lists every font in `file`. It leaves out those it can't read, those without a
/// name and those past the first few hundred of a collection.
fn lists_all_fonts(file: &FileEntry) -> io::Result<bool> {
    let path = &file.key.path;
    let mut font = Vec::new();
    File::open(path)?.take(12).read_to_end(&mut font)?;
    if WebFont::of(&font).is_some() {
        font = font_bytes(path)?;
    }
    // A variable font's named instances have its index.
    let listed: BTreeSet<u32> = file.faces.iter().map(|face| face.index).collect();
    Ok(fonts_in(&font) == Some(listed.len()))
}

/// What the file at `path` holds: a Mac suitcase font has all of it in its resource fork.
fn content(path: &Path) -> io::Result<Vec<u8>> {
    let data = std::fs::read(path)?;
    if data.is_empty() && cfg!(target_os = "macos") {
        return std::fs::read(path.join("..namedfork/rsrc"));
    }
    Ok(data)
}

/// Whether the file at `kept` is the file or link at `going`, by a path the system gives no hint of:
/// one folder can be mounted in two places, and a share be reached by two names. A file made beside
/// `going` for a moment shows in the other folder then. It is one the library skips, should the app
/// die before it goes.
fn is_same_file(kept: &Path, going: &Path) -> io::Result<bool> {
    let Some(trail) = trail(kept) else { return Ok(true) };
    let folders: Vec<&Path> = trail.iter().filter(|at| at.file_name() == going.file_name()).filter_map(|at| at.parent()).collect();
    if folders.is_empty() {
        return Ok(false);
    }
    let probe = Probe::beside(going)?;
    Ok(folders.iter().any(|folder| probe.shows_in(folder)))
}

/// An empty file with a name no other has, removed when dropped.
struct Probe(PathBuf);

impl Probe {
    fn beside(file: &Path) -> io::Result<Probe> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_nanos());
        let at = file.with_file_name(format!(".fontcraft-{}-{now}{STAGING}", std::process::id()));
        OpenOptions::new().write(true).create_new(true).open(&at)?;
        Ok(Probe(at))
    }

    fn shows_in(&self, folder: &Path) -> bool {
        self.0.file_name().is_some_and(|name| std::fs::symlink_metadata(folder.join(name)).is_ok())
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0) {
            log::warn!("removing {}: {e}", self.0.display());
        }
    }
}

/// Whether the library is yet to notice that one of the files `gone` was deleted: it is among the
/// `listed` ones, though not on disk as listed. A folder of `away` is not looked at until it is
/// back, so its files are not waited for.
fn awaited<'f>(mut listed: impl Iterator<Item = &'f FileKey>, gone: &[FileKey], away: &[PathBuf]) -> bool {
    let gone: BTreeMap<&Path, &FileKey> = gone.iter().map(|key| (key.path.as_path(), key)).collect();
    listed.any(|key| {
        gone.get(key.path.as_path()) == Some(&key) && !away.iter().any(|root| key.path.starts_with(root)) && !unchanged(&key.path, key.stamp)
    })
}

/// Whether the file `key`, whose deletion was confirmed, can be deleted now: the files that were read
/// and keep its fonts, or why it stays. `stays` tells which files stay and `used` which ones
/// activation uses. Those that stay are read, to tell whether they keep the fonts of this one, which
/// takes a while; then `stays` is asked again about each one that counts, and this one is looked at
/// last, so the caller is to queue its move at once, which looks at those files again as it starts
/// ([`no_longer_kept`]). The installed fonts are listed ([`Library::knows_installed`]).
fn why_it_stays(
    library: &Library,
    key: &FileKey,
    stays: &dyn Fn(&FileKey) -> bool,
    used: &trash::Used,
    words: &LibraryWords,
) -> Result<HashSet<FileKey>, String> {
    let changed = || match Stamp::at(&key.path) {
        None => Some(words.duplicates_gone.as_str().to_owned()),
        Some(now) => (now != key.stamp).then(|| words.duplicates_rewritten.as_str().to_owned()),
    };
    if let Some(why) = changed() {
        return Err(why);
    }
    let Some(file) = library_file(&library.snapshot, &key.path).filter(|file| file.key == *key) else {
        return Err(words.duplicates_rewritten.as_str().to_owned());
    };
    if library.is_installed(&key.path) {
        return Err(words.duplicates_installed.as_str().to_owned());
    }
    if let Some(why) = no_copy(last_in(&library.snapshot, file, stays), words) {
        return Err(why);
    }
    if !library.activation.is_running() || library.file_in_use(&key.path) || used.holds(&key.path) {
        return Err(trash::unknown(library, words).unwrap_or_else(|| words.trash_still_active.as_str().to_owned()));
    }
    if !library.duplicates.ticked.contains(&key.path) {
        return Err(words.duplicates_unticked.as_str().to_owned());
    }
    let unchecked = |e: &io::Error| words.duplicates_unchecked.fill(&[("error", e.to_string().as_str())]).to_string();
    let all = match lists_all_fonts(file) {
        Ok(all) => all,
        Err(e) => return Err(unchecked(&e)),
    };
    // The files read, each with whether it keeps the fonts of this one.
    let read: RefCell<HashMap<FileKey, bool>> = RefCell::default();
    let failed: RefCell<Option<io::Error>> = RefCell::default();
    let look = |other: &Path| {
        keeps_fonts_of(other, &key.path, all).unwrap_or_else(|e| {
            log::warn!("{} may not keep the fonts of {}: {e}", other.display(), key.path.display());
            failed.borrow_mut().get_or_insert(e);
            false
        })
    };
    let keeps = |other: &FileKey| stays(other) && *read.borrow_mut().entry(other.clone()).or_insert_with(|| look(&other.path));
    let last = last_in(&library.snapshot, file, &keeps);
    if !last.is_empty() {
        return Err(match &*failed.borrow() {
            Some(e) => unchecked(e),
            None if !all => words.duplicates_unlisted.as_str().to_owned(),
            None => words.duplicates_no_whole_copy.fill(&[("fonts", last.join(", ").as_str())]).to_string(),
        });
    }
    // Other programs go on during the read.
    #[cfg(test)]
    library.duplicates.during_read.iter().for_each(|change| change());
    let still_keeps = |other: &FileKey| read.borrow().get(other) == Some(&true) && stays(other);
    if let Some(why) = no_copy(last_in(&library.snapshot, file, &still_keeps), words).or_else(changed) {
        return Err(why);
    }
    Ok(read.into_inner().into_iter().filter_map(|(other, keeps)| keeps.then_some(other)).collect())
}

/// Why a file stays that holds the last copy of the fonts `last`; `None` when there are none.
fn no_copy(last: Vec<String>, words: &LibraryWords) -> Option<String> {
    (!last.is_empty()).then(|| words.duplicates_no_copy.fill(&[("fonts", last.join(", ").as_str())]).to_string())
}

/// Why each of the files of `kept`, whose move to the trash starts now, has to stay after all, by
/// path: a font in it has no copy or other version left among the files beside it, those that were
/// read and kept its fonts ([`why_it_stays`]), that the library still lists and that are on disk as
/// they were read. Only file stamps are compared. A file that is itself gone or changed is left for
/// the move to name.
pub(super) fn no_longer_kept(library: &Library, kept: &[(FileKey, HashSet<FileKey>)], words: &LibraryWords) -> BTreeMap<PathBuf, String> {
    let without: BTreeSet<PathBuf> = kept.iter().map(|(key, _)| key.path.clone()).chain(library.trash.leaving_files()).collect();
    let stays = stays_without(&without);
    let why = |(key, kept): &(FileKey, HashSet<FileKey>)| {
        let Some(file) = library_file(&library.snapshot, &key.path).filter(|file| file.key == *key) else {
            return unchanged(&key.path, key.stamp).then(|| words.duplicates_rewritten.as_str().to_owned());
        };
        no_copy(last_in(&library.snapshot, file, &|other: &FileKey| kept.contains(other) && stays(other)), words)
    };
    kept.iter().filter_map(|file| Some((file.0.path.clone(), why(file)?))).collect()
}

/// The paths of `paths` that are not files of the library's folders in `snapshot`: unscanned
/// files, files outside the folders and installed fonts.
fn outside(snapshot: &Snapshot, paths: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    paths.iter().filter(|path| library_file(snapshot, path).is_none()).cloned().collect()
}

/// Why deleting `paths` is refused in `snapshot`: a path that is not a library file, or a font
/// whose last copy that is not `leaving` too is among them.
fn refusal(snapshot: &Snapshot, paths: &BTreeSet<PathBuf>, leaving: &BTreeSet<PathBuf>, words: &LibraryWords) -> Option<String> {
    let outside = outside(snapshot, paths);
    if !outside.is_empty() {
        let files = outside.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(", ");
        return Some(words.duplicates_not_library.fill(&[("files", files.as_str())]).to_string());
    }
    let lost = lost(snapshot, paths, &stays_without(&(paths | leaving)));
    if !lost.is_empty() {
        return Some(words.duplicates_last_copy.fill(&[("fonts", lost.join(", ").as_str())]).to_string());
    }
    None
}

/// Whether a face in `state` is wanted, so it is deactivated before its file is deleted.
fn wanted(state: &FaceState) -> bool {
    matches!(state, FaceState::Active | FaceState::Pending | FaceState::Waiting(_) | FaceState::Blocked(_) | FaceState::Failed(_))
}

/// The files in the library's folders that hold each of `faces`, fonts of the files `ticked`: one is
/// activated again from a file of these that is there then.
fn holders(snapshot: &Snapshot, ticked: &BTreeSet<PathBuf>, faces: &[FaceId]) -> BTreeMap<PathBuf, BTreeSet<FaceId>> {
    let mut holders: BTreeMap<PathBuf, BTreeSet<FaceId>> = BTreeMap::new();
    for file in ticked.iter().filter_map(|path| library_file(snapshot, path)) {
        let here: BTreeSet<FaceId> = file.faces.iter().map(|face| face.id).filter(|face| faces.contains(face)).collect();
        if !here.is_empty() {
            holders.insert(file.key.path.clone(), here);
        }
    }
    for record in faces.iter().filter_map(|&face| snapshot.face(face)) {
        for (_, path) in files_of(snapshot, record) {
            holders.entry(path).or_default().insert(record.id);
        }
    }
    holders
}

impl Library {
    /// The lists of the copies and of the versions, without the files on their way to the trash,
    /// worked out once for a snapshot and these files.
    pub(crate) fn duplicate_lists(&mut self) -> Lists {
        let at = self.snapshot.generation;
        let leaving = self.trash.leaving_files();
        match &self.duplicates.listed {
            Some((of, without, lists)) if *of == at && *without == leaving => lists.clone(),
            _ => {
                let lists = [Arc::new(duplicates(&self.snapshot, &leaving)), Arc::new(versions(&self.snapshot, &leaving))];
                self.duplicates.listed = Some((at, leaving, lists.clone()));
                lists
            }
        }
    }

    /// The fonts in more than one file of the library's folders ([`duplicates`]).
    #[cfg(test)]
    pub(crate) fn duplicates(&mut self) -> Arc<Vec<Duplicate>> {
        let [copies, _] = self.duplicate_lists();
        copies
    }

    /// Ticks every file of `group` but the one of each font that `keep` names ([`all_but`]), and
    /// unticks the group's others. A picked file stays unticked when a font in it has, in the files
    /// left unticked, no exact copy for [`Group::Copies`], or neither a copy nor another version for
    /// [`Group::Versions`] ([`last_in`]).
    pub(crate) fn tick_all_but(&mut self, group: Group, keep: Keep) {
        let [copies, versions] = self.duplicate_lists();
        let list = match group {
            Group::Copies => copies,
            Group::Versions => versions,
        };
        let picked = all_but(&list, keep);
        let mut ticked: BTreeSet<PathBuf> = (*self.ticked_copies()).clone();
        for copy in list.iter().flat_map(|duplicate| &duplicate.copies) {
            ticked.remove(&copy.path);
        }
        ticked.extend(picked.iter().cloned());
        for path in &picked {
            let stays = |key: &FileKey| !ticked.contains(&key.path);
            let needed = |file: &FileEntry| match group {
                Group::Copies => without_copy(&self.snapshot, file, &stays).next().is_some(),
                Group::Versions => !last_in(&self.snapshot, file, &stays).is_empty(),
            };
            if library_file(&self.snapshot, path).is_some_and(needed) {
                ticked.remove(path);
            }
        }
        self.duplicates.ticked.set(ticked);
    }

    /// The move of the last deletion, while Undo can put a file of it back.
    pub(crate) fn deletion_to_undo(&self) -> Option<String> {
        self.duplicates.outcome.as_ref()?.undo.clone().filter(|name| self.trash.holds(name))
    }

    /// Has the Undo that was just pressed take back the move `name`, not the latest one.
    pub(crate) fn ask_to_undo(&mut self, name: String) {
        self.trash.ask_for(name);
    }

    /// Whether a ticked file has a font of which no file that stays has an exact copy, and how many
    /// such fonts are active.
    pub(crate) fn lost_versions(&self) -> (bool, u64) {
        let ticked = &self.duplicates.ticked;
        let stays = |key: &FileKey| !ticked.contains(&key.path) && !self.trash.leaving(&key.path);
        let mut lost: BTreeSet<FaceId> = BTreeSet::new();
        for file in ticked.iter().filter_map(|path| library_file(&self.snapshot, path)) {
            lost.extend(without_copy(&self.snapshot, file, &stays).map(|face| face.id));
        }
        let state = self.activation.state();
        (!lost.is_empty(), lost.iter().filter(|&&face| *state.face(face) == FaceState::Active).count() as u64)
    }

    /// The ticked files. One the list no longer has can't be ticked.
    pub(crate) fn ticked_copies(&mut self) -> Ticks {
        let [list, versions] = self.duplicate_lists();
        let ticked = &mut self.duplicates.ticked;
        if !self.duplicates.checked.as_ref().is_some_and(|(revision, with)| *revision == ticked.revision && Arc::ptr_eq(with, &list)) {
            let listed: BTreeSet<&PathBuf> =
                list.iter().chain(&*versions).flat_map(|duplicate| duplicate.copies.iter().map(|copy| &copy.path)).collect();
            if ticked.iter().any(|path| !listed.contains(path)) {
                ticked.retain(|path| listed.contains(path));
            }
            self.duplicates.checked = Some((ticked.revision, list));
        }
        self.duplicates.ticked.clone()
    }

    /// Moves the files `paths` to the trash, once their active fonts are deactivated, each if it is
    /// ticked and nothing else keeps it ([`why_it_stays`]). Refused as a whole, with the reason in
    /// the outcome, while another deletion is under way, while a path is not a file of the
    /// library's folders, while it would take the last copy of a font, or while activation can't
    /// be changed.
    pub(crate) fn delete_copies(&mut self, paths: Vec<PathBuf>, words: &LibraryWords) {
        self.duplicates.confirming = false;
        let ticked: BTreeSet<PathBuf> = paths.into_iter().collect();
        if ticked.is_empty() {
            return;
        }
        if self.duplicates.busy() {
            self.refuse_deletion(words.duplicates_busy.as_str().to_owned());
            return;
        }
        if let Some(refused) = refusal(&self.snapshot, &ticked, &self.trash.leaving_files(), words) {
            self.refuse_deletion(refused);
            // The page offers no such deletion: the files on disk are not as the library read them.
            self.service.rescan();
            return;
        }
        let state = self.activation.state_arc();
        let files: Vec<FileKey> = ticked.iter().filter_map(|path| library_file(&self.snapshot, path)).map(|file| file.key.clone()).collect();
        let mut faces: Vec<FaceId> = ticked
            .iter()
            .filter_map(|path| library_file(&self.snapshot, path))
            .flat_map(|file| file.faces.iter().map(|face| face.id))
            .filter(|&face| wanted(state.face(face)) || self.copies.moving(face))
            .collect();
        faces.sort();
        faces.dedup();
        if !faces.is_empty() {
            if let Some(why) = self.activation.refused(words) {
                self.refuse_deletion(words.duplicates_refused.fill(&[("reason", why.as_str())]).to_string());
                return;
            }
            self.turn_off_for_deletion(holders(&self.snapshot, &ticked, &faces));
        }
        self.duplicates.outcome = None;
        self.duplicates.waiting = Some((files, faces));
    }

    /// Says on the page, and to a screen reader at once, why nothing was deleted.
    fn refuse_deletion(&mut self, refused: String) {
        announce(&self.repaint, refused.clone(), Politeness::Assertive);
        self.duplicates.outcome = Some(Outcome { refused: Some(refused), ..Outcome::default() });
        self.repaint.request_repaint();
    }
}

/// Moves the waiting files that nothing keeps ([`why_it_stays`]) to the trash once the installed
/// fonts are listed and none of the fonts in the files waits for the activation worker, and
/// activates the fonts again once the library no longer lists the deleted files.
pub(super) fn pump(library: &mut Library, words: &LibraryWords) {
    if let Some((files, faces)) = library.duplicates.waiting.take() {
        let state = library.activation.state_arc();
        let held = files.iter().filter_map(|key| library_file(&library.snapshot, &key.path)).flat_map(|file| file.faces.iter().map(|face| face.id));
        let pending = faces.iter().copied().chain(held).any(|face| *state.face(face) == FaceState::Pending);
        // A worker that ended answers no more; the files then stay, with the reason.
        if library.knows_installed() && (!pending || !library.activation.is_running()) {
            let ticked = &library.duplicates.ticked;
            let going: BTreeSet<PathBuf> = files.iter().map(|key| key.path.clone()).filter(|path| ticked.contains(path)).collect();
            let without = &going | &library.trash.leaving_files();
            let stays = stays_without(&without);
            let used = trash::Used::of(library.activation.latest_state());
            let (mut going, mut failed) = (Vec::new(), Vec::new());
            for key in files {
                match why_it_stays(library, &key, &stays, &used, words) {
                    Ok(kept) => going.push((key, kept)),
                    Err(why) => failed.push((key.path, why)),
                }
            }
            let files: Vec<FileKey> = going.iter().map(|(key, _)| key.clone()).collect();
            for key in &files {
                library.duplicates.ticked.remove(&key.path);
            }
            let none = going.is_empty();
            if !none {
                trash::move_duplicates(library, going);
            }
            library.duplicates.moving = Some(Moving { files, failed, turned_off: !faces.is_empty() });
            if none {
                moved(library, 0, Vec::new(), None, words);
            }
        } else {
            library.duplicates.waiting = Some((files, faces));
        }
    }
    if let Some(gone) = library.duplicates.reactivate.take() {
        if awaited(library.snapshot.files.iter().map(|file| &file.key), &gone, &library.status.unavailable) {
            library.duplicates.reactivate = Some(gone);
        } else {
            library.turn_on_after_deletion();
        }
    }
}

/// Says how the deletion under way went, now that `moved` of its files are in the trash, as the move
/// `undo` on the record, and those of `stayed` are not, each with the reason. Those are ticked again,
/// for another try.
pub(super) fn moved(library: &mut Library, moved: usize, stayed: Vec<(PathBuf, String)>, undo: Option<String>, words: &LibraryWords) {
    let Some(Moving { files, mut failed, turned_off }) = library.duplicates.moving.take() else { return };
    // A tick is for the file as it was: none goes to one the library has read anew since.
    let as_ticked = |path: &Path| library_file(&library.snapshot, path).is_some_and(|file| files.contains(&file.key));
    let again: Vec<PathBuf> = stayed.iter().filter(|(path, _)| as_ticked(path)).map(|(path, _)| path.clone()).collect();
    if !again.is_empty() {
        library.duplicates.ticked.extend(again);
    }
    failed.extend(stayed);
    library.service.rescan();
    // The move says itself how many files went.
    if !failed.is_empty() {
        let line = |(file, error): &(PathBuf, String)| {
            words.duplicates_failed.fill(&[("file", file.display().to_string().as_str()), ("error", error.as_str())]).to_string()
        };
        announce(&library.repaint, failed.iter().map(line).collect::<Vec<_>>().join(" "), Politeness::Assertive);
    }
    if turned_off {
        let gone = |key: &FileKey| !failed.iter().any(|(path, _)| *path == key.path);
        library.duplicates.reactivate = Some(files.into_iter().filter(gone).collect());
    }
    library.duplicates.outcome = Some(Outcome { deleted: moved, failed, refused: None, undo: undo.filter(|_| moved > 0) });
    library.repaint.request_repaint();
}

impl Library {
    /// The names of the fonts whose last copy is among the ticked files: the others are ticked or
    /// on their way to the trash. Asked for each frame, so it goes by the files as the library read
    /// them: what changed on disk since, and links between copies, are left to the deletion, which
    /// looks at each file.
    fn lost_copies(&self) -> Arc<Vec<String>> {
        let ticked = &self.duplicates.ticked;
        if ticked.is_empty() {
            return Arc::default();
        }
        let key = (ticked.revision, self.snapshot.generation, self.trash.leaving_files());
        let mut kept = self.duplicates.lost.borrow_mut();
        match &*kept {
            Some((of, lost)) if *of == key => Arc::clone(lost),
            _ => {
                let names = Arc::new(lost(&self.snapshot, ticked, &|file: &FileKey| !ticked.contains(&file.path) && !key.2.contains(&file.path)));
                *kept = Some((key, Arc::clone(&names)));
                names
            }
        }
    }

    /// Why the ticked copies can't be deleted: they hold the last copy of a font.
    pub(crate) fn keep_one(&self, words: &LibraryWords) -> Option<String> {
        let lost = self.lost_copies();
        if lost.is_empty() {
            return None;
        }
        let mut fonts = lost.iter().take(NAMES).map(String::as_str).collect::<Vec<_>>().join(", ");
        if lost.len() > NAMES {
            fonts.push_str(", …");
        }
        Some(words.duplicates_keep_one.fill(&[("fonts", fonts.as_str())]).to_string())
    }

    /// Opens Settings on the Duplicates page.
    pub(crate) fn show_duplicates(&mut self) {
        self.activation_ui.settings.open_on(PAGE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::flow_tests::temp_folder;

    #[test]
    fn a_deleted_file_is_waited_for_only_while_the_library_will_notice() {
        let folder = temp_folder("duplicates-awaited");
        let at = |name: &str| folder.0.join(name);
        for name in ["gone", "back"] {
            std::fs::write(at(name), name).expect("a file is written");
        }
        let key = |name: &str| FileKey::at(&at(name)).expect("the file is there");
        let (gone, back) = (key("gone"), key("back"));
        std::fs::remove_file(at("gone")).expect("the file goes");
        let written_again = FileKey { stamp: Stamp { len: gone.stamp.len + 1, ..gone.stamp }, ..gone.clone() };
        let away = [folder.0.clone()];
        // What the library lists, the folders it can't reach, and whether to wait.
        let cases: [(&FileKey, &[PathBuf], bool); 4] = [(&gone, &[], true), (&gone, &away, false), (&written_again, &[], false), (&back, &[], false)];
        for (listed, away, waits) in cases {
            assert_eq!(awaited(std::iter::once(listed), &[gone.clone(), back.clone()], away), waits, "{listed:?}, away {away:?}");
        }
    }

    #[test]
    fn a_file_of_the_same_name_in_another_folder_is_another_file_and_the_look_leaves_nothing_behind() {
        let folder = temp_folder("duplicates-probe");
        let at = |name: &str| folder.0.join(name);
        for name in ["a", "b"] {
            std::fs::create_dir(at(name)).expect("the folder is made");
            std::fs::write(at(name).join("font"), "font").expect("a file is written");
        }
        assert!(!is_same_file(&at("a/font"), &at("b/font")).expect("the folder can be written to"));
        let left = std::fs::read_dir(at("b")).expect("the folder is there").count();
        assert_eq!(left, 1, "only the font is there");
        let probe = Probe::beside(&at("b/font")).expect("the folder can be written to");
        assert!(probe.shows_in(&at("b")) && !probe.shows_in(&at("a")), "it shows in its own folder alone");
    }

    /// A collection of `count` fonts that are all `first`, then `last`. Each one's tables are in it once.
    fn collection(first: &[u8], count: usize, last: &[u8]) -> Vec<u8> {
        let number = |n: usize| u32::try_from(n).expect("small").to_be_bytes();
        let head = 12 + 4 * (count + 1);
        let mut file = b"ttcf\0\x01\0\0".to_vec();
        file.extend(number(count + 1));
        for _ in 0..count {
            file.extend(number(head));
        }
        file.extend(number(head + first.len().next_multiple_of(4)));
        for font in [first, last] {
            let start = file.len();
            file.extend_from_slice(font);
            // A table's offset counts from the start of the file.
            for table in 0..usize::from(u16::from_be_bytes([font[4], font[5]])) {
                let field = start + 12 + 16 * table + 8;
                let offset = u32::from_be_bytes(file[field..field + 4].try_into().expect("four bytes"));
                file[field..field + 4].copy_from_slice(&number(offset as usize + start));
            }
            file.resize(file.len().next_multiple_of(4), 0);
        }
        file
    }

    #[test]
    fn a_collection_damaged_in_any_of_its_fonts_does_not_keep_the_fonts_of_a_whole_one() {
        use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

        let folder = temp_folder("duplicates-collection");
        let (kept, going) = (folder.0.join("kept.ttc"), folder.0.join("going.ttc"));
        for before in [1, 63, 64, 100] {
            let whole = collection(UBUNTU_LIGHT, before, HACK_REGULAR);
            let mut damaged = whole.clone();
            // Within the glyph outlines of the last font.
            let last = whole.len() - HACK_REGULAR.len().next_multiple_of(4);
            damaged[last + 30_000..last + 200_000].fill(0);
            std::fs::write(&going, &whole).expect("a file is written");
            std::fs::write(&kept, &damaged).expect("a file is written");
            assert!(!keeps_fonts_of(&kept, &going, true).expect("both can be read"), "the font after {before} others is damaged");
            std::fs::write(&kept, &whole).expect("a file is written");
            assert!(keeps_fonts_of(&kept, &going, true).expect("both can be read"), "both files are whole, with {before} fonts before the last");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_by_a_second_path_to_its_folder_is_the_same_file() {
        let folder = temp_folder("duplicates-second-path");
        let at = |name: &str| folder.0.join(name);
        std::fs::create_dir(at("a")).expect("the folder is made");
        std::fs::write(at("a/font"), "font").expect("a file is written");
        std::os::unix::fs::symlink(at("a"), at("b")).expect("a link is made");
        assert!(is_same_file(&at("b/font"), &at("a/font")).expect("the folder can be written to"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_stays_only_if_it_is_unchanged_and_leads_through_no_deleted_one() {
        use std::os::unix::fs::symlink;

        let folder = temp_folder("duplicates-links");
        let at = |name: &str| folder.0.join(name);
        for name in ["kept", "going", "changed"] {
            std::fs::write(at(name), name).expect("a file is written");
        }
        std::fs::create_dir(at("folder")).expect("the folder is made");
        std::fs::write(at("folder/going"), "going").expect("a file is written");
        for (to, link) in [("kept", "to-kept"), ("going", "to-going"), ("to-going", "to-link"), ("folder", "other"), ("to-kept", "going-link")] {
            symlink(at(to), at(link)).expect("a link is made");
        }
        symlink("going", at("relative")).expect("a link is made");
        symlink(at("going-link"), at("through")).expect("a link is made");
        let names = ["kept", "to-kept", "going", "to-going", "to-link", "relative", "other/going", "going-link", "through", "changed"];
        let keys: Vec<FileKey> = names.iter().map(|name| FileKey::at(&at(name)).expect("the file is there")).collect();
        std::fs::write(at("changed"), "another font").expect("a file is written");
        let going: BTreeSet<PathBuf> = ["going", "folder/going", "going-link"].iter().map(|name| at(name)).collect();
        let stays = stays_without(&going);
        let kept: Vec<&str> = names.iter().zip(&keys).filter(|&(_, key)| stays(key)).map(|(name, _)| *name).collect();
        assert_eq!(kept, ["kept", "to-kept"]);
    }
}
