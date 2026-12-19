//! Conflict detection: before a file is registered, each face it brings is compared by PostScript
//! name (the name documents and the system look fonts up by) with the fonts installed on the
//! system, the faces already active, and the other files of the batch.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use craft::font_catalog::{Catalog, FontEnv, Os, Source};
use craft_font_library::{FaceId, FileEntry, Stamp, read_file};
use serde_json::Map;
use skrifa::raw::TableProvider;

use crate::journal::sha256_file;
use crate::ledger::{Choice, FileState, Ledger};

/// The file name prefix of the font store's copies in macOS's user font folder, which the store
/// shares with the user's own fonts.
const STORE_PREFIX: &str = "Craft-";

/// Where an installed font comes from, by its folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// Shipped with the operating system: no face of ours may shadow it.
    OsShipped,
    /// Installed by the suite's font store.
    FontStore,
    /// Installed by the user or another app.
    User,
}

/// The folders that tell [`Origin`]s apart on one system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Places {
    /// The system whose path rules apply (Windows paths compare ignoring case).
    pub os: Os,
    /// The folders of the fonts the operating system ships.
    pub shipped: Vec<PathBuf>,
    /// The font store's folder in the user's fonts; `None` where the store has none.
    pub store: Option<PathBuf>,
}

impl Places {
    /// The folders of the system `env` describes, with the font store's folder in the user's
    /// fonts (`craft::font_store::OsFontFolder::dir`, which the app passes in so this crate
    /// doesn't build the store's network stack).
    pub fn for_env(env: &FontEnv, store: Option<PathBuf>) -> Places {
        let shipped = match env.os {
            Os::MacOs => vec![env.root.join("System/Library/Fonts"), env.root.join("System/Library/AssetsV2")],
            Os::Windows => env.windir.iter().map(|w| w.join("Fonts")).collect(),
            // The distribution's folders; `/usr/local/share/fonts` and the user's folders are not shipped.
            Os::Unix => vec![env.root.join("usr/share/fonts"), env.root.join("usr/X11R6/lib/X11/fonts")],
            Os::Haiku | Os::None => Vec::new(),
        };
        Places { os: env.os, shipped, store }
    }

    /// Where the installed font file at `path` comes from.
    pub fn origin(&self, path: &Path) -> Origin {
        if self.shipped.iter().any(|dir| self.within(path, dir)) {
            return Origin::OsShipped;
        }
        let in_store = self.store.as_deref().is_some_and(|store| match self.os {
            Os::MacOs => path.parent() == Some(store) && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(STORE_PREFIX)),
            _ => self.within(path, store),
        });
        if in_store { Origin::FontStore } else { Origin::User }
    }

    /// Whether `path` is inside the folder `dir`.
    fn within(&self, path: &Path, dir: &Path) -> bool {
        if self.os != Os::Windows {
            return path.starts_with(dir);
        }
        let norm = |p: &Path| {
            let text = p.to_string_lossy().replace('\\', "/").to_lowercase();
            text.strip_prefix("//?/").unwrap_or(&text).trim_end_matches('/').to_owned()
        };
        let (path, dir) = (norm(path), norm(dir));
        path.strip_prefix(&dir).is_some_and(|rest| rest.starts_with('/'))
    }
}

/// The system's catalog of installed fonts, with the platform's font service asked too. Its first
/// scan runs on first use.
pub fn system_catalog() -> Catalog {
    Catalog::new(FontEnv::from_process()).with_font_service(true)
}

/// What makes two paths one file, through links and bind mounts. Off Unix, the canonical path:
/// stable Rust offers no Windows file id without `unsafe`, so a hard link there is a different
/// file.
#[cfg(unix)]
type FileId = (u64, u64);
#[cfg(not(unix))]
type FileId = PathBuf;

fn file_id(path: &Path) -> Option<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        std::fs::canonicalize(path).ok()
    }
}

/// A face installed on the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledFace {
    /// Its file.
    pub path: PathBuf,
    /// Its index in the file.
    pub index: u32,
    /// Its id; `None` when the file can't be read as a font.
    pub face: Option<FaceId>,
    /// Where it comes from.
    pub origin: Origin,
}

/// A face the catalog lists.
struct Listed {
    path: PathBuf,
    index: u32,
}

/// An installed file as it was read, while its stamp holds.
struct ReadFile {
    stamp: Stamp,
    id: Option<FileId>,
    /// Index, lower-cased PostScript name and id of each face.
    faces: Vec<(u32, Option<String>, FaceId)>,
}

/// The faces installed on the system by lower-cased PostScript name, from a [`Catalog`]'s scan.
/// Face ids are read from a file only when a face of a batch has one of its names, and kept
/// while the file's stamp holds. Refreshing and classifying read files: off the UI thread.
pub struct InstalledIndex {
    places: Places,
    /// The catalog's id and generation the names come from.
    from: Option<(u64, u64)>,
    names: HashMap<String, Vec<Listed>>,
    read: HashMap<PathBuf, ReadFile>,
}

impl InstalledIndex {
    /// An empty index whose origins follow `places`.
    pub fn new(places: Places) -> InstalledIndex {
        InstalledIndex { places, from: None, names: HashMap::new(), read: HashMap::new() }
    }

    /// Brings the index up to date with `catalog`'s last scan (the first scan runs here when none
    /// has); the caller rescans it when fonts were installed or removed. Returns whether the
    /// installed fonts changed.
    pub fn refresh(&mut self, catalog: &Catalog) -> bool {
        let faces = catalog.scanned_faces();
        let from = (catalog.id(), catalog.generation());
        if self.from == Some(from) {
            return false;
        }
        self.names.clear();
        for info in faces {
            if info.source != Source::System {
                continue;
            }
            let (Some(path), Some(name)) = (info.path, info.postscript_name) else { continue };
            self.names.entry(name.to_lowercase()).or_default().push(Listed { path, index: info.index });
        }
        let listed: HashSet<&Path> = self.names.values().flatten().map(|l| l.path.as_path()).collect();
        self.read.retain(|path, _| listed.contains(path.as_path()));
        self.from = Some(from);
        true
    }

    /// Those of `faces` (PostScript name and id) that are installed: an installed face that isn't
    /// one of ours has the name and the same id. Reads only the files of installed faces with one
    /// of the names.
    pub fn installed<'a>(&mut self, faces: impl IntoIterator<Item = (&'a str, FaceId)>, ledger: &Ledger, link_dir: Option<&Path>) -> Vec<FaceId> {
        let ours = Ours { ledger, link_dir, ids: OnceCell::new() };
        faces
            .into_iter()
            .filter(|(name, id)| !name.is_empty() && self.named(&name.to_lowercase(), &ours).iter().any(|o| o.face == Some(*id)))
            .map(|(_, id)| id)
            .collect()
    }

    /// The installed faces called `name` (lower-cased) that aren't `ours`.
    fn named(&mut self, name: &str, ours: &Ours) -> Vec<InstalledFace> {
        let Some(listed) = self.names.get(name) else { return Vec::new() };
        let mut found = Vec::new();
        for l in listed {
            if ours.has_path(&l.path) {
                continue;
            }
            let Some(stamp) = Stamp::at(&l.path) else { continue };
            let read = self.read.entry(l.path.clone()).or_insert_with(|| ReadFile { stamp, id: None, faces: Vec::new() });
            if read.stamp != stamp || read.id.is_none() {
                *read = ReadFile { stamp, id: file_id(&l.path), faces: face_ids(&l.path) };
            }
            if read.id.as_ref().is_some_and(|id| ours.has_id(id)) {
                continue;
            }
            let at_index = || read.faces.iter().filter(|f| f.0 == l.index);
            let face = at_index().find(|f| f.1.as_deref() == Some(name)).or_else(|| at_index().next()).map(|f| f.2);
            found.push(InstalledFace { path: l.path.clone(), index: l.index, face, origin: self.places.origin(&l.path) });
        }
        found
    }
}

/// The faces of the file at `path` with their lower-cased PostScript names and ids.
fn face_ids(path: &Path) -> Vec<(u32, Option<String>, FaceId)> {
    let Some(entry) = read_file(path) else { return Vec::new() };
    entry.faces.into_iter().map(|f| (f.index, f.postscript_name.map(|n| n.to_lowercase()), f.id)).collect()
}

/// The files this app registered, which are never conflicts.
struct Ours<'a> {
    ledger: &'a Ledger,
    link_dir: Option<&'a Path>,
    ids: OnceCell<HashSet<FileId>>,
}

impl Ours<'_> {
    fn has_path(&self, path: &Path) -> bool {
        self.link_dir.is_some_and(|dir| path.starts_with(dir)) || self.ledger.file(path).is_some()
    }

    fn has_id(&self, id: &FileId) -> bool {
        self.ids.get_or_init(|| self.ledger.files.iter().filter_map(|f| file_id(&f.path)).collect()).contains(id)
    }
}

/// One of our active faces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveFace {
    /// Its file, registered.
    pub path: PathBuf,
    /// The face; `None` when the ledger entry doesn't pair its faces with their names.
    pub face: Option<FaceId>,
}

/// A face of the batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchFace {
    /// Its file.
    pub path: PathBuf,
    /// Its index in the file.
    pub index: u32,
    /// The face.
    pub face: FaceId,
}

/// What stands in the way of one face of a file to register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// The same face is installed: the face is installed, not activated.
    Installed(InstalledFace),
    /// A different face the operating system ships has the name: blocked, with no override.
    OsShipped(InstalledFace),
    /// Different installed faces have the name. Default: skip; "activate anyway" is remembered
    /// in the ledger's choices ([`choice`]), and `remembered` says every one of them was.
    WithInstalled {
        /// The installed faces.
        others: Vec<InstalledFace>,
        /// The user chose to activate anyway over each of them, and none of their files changed since.
        remembered: bool,
    },
    /// Other faces of ours that are active have the name. Default: keep them.
    WithActive(Vec<ActiveFace>),
}

/// The user's answer to a question about a conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Don't activate the face.
    Skip,
    /// Activate it beside the installed face.
    ActivateAnyway,
    /// Keep the active face, and don't activate this one.
    KeepActive,
    /// Activate this one and deactivate the active one.
    UseThis,
    /// Activate this face of a [`Clash`], and not the others.
    Pick(FaceId),
}

impl Conflict {
    /// The answer a question about this conflict starts at; `None` when the user isn't asked:
    /// the face is installed, blocked, or the answer was remembered.
    pub fn question(&self) -> Option<Answer> {
        match self {
            Conflict::Installed(_) | Conflict::OsShipped(_) | Conflict::WithInstalled { remembered: true, .. } => None,
            Conflict::WithInstalled { remembered: false, .. } => Some(Answer::Skip),
            Conflict::WithActive(_) => Some(Answer::KeepActive),
        }
    }
}

/// A conflict of one face of a file to register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The file to register.
    pub path: PathBuf,
    /// The face.
    pub face: FaceId,
    /// Its PostScript name.
    pub postscript: String,
    /// What stands in its way.
    pub conflict: Conflict,
}

/// Faces of different files of one batch with the same PostScript name: only one is activated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    /// The name, as the first face spells it.
    pub postscript: String,
    /// The faces, the default pick first: the newer `head.fontRevision`, then the file modified
    /// later.
    pub faces: Vec<BatchFace>,
}

/// Everything that stands in the way of a batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conflicts {
    /// By face, in batch order.
    pub faces: Vec<Finding>,
    /// Within the batch. A face that is installed or blocked takes no part.
    pub clashes: Vec<Clash>,
}

/// The conflicts of registering the files `batch`, given what `ledger` holds (its files, and the
/// choices made before) and our folder of links (Linux), whose files are ours. Every face of a
/// file counts, wanted or not, since the system registers whole files. `installed` should be
/// [`InstalledIndex::refresh`]ed first.
pub fn classify<'a>(
    batch: impl IntoIterator<Item = &'a FileEntry>,
    installed: &mut InstalledIndex,
    ledger: &Ledger,
    link_dir: Option<&Path>,
) -> Conflicts {
    let batch: Vec<&FileEntry> = batch.into_iter().collect();
    let in_batch: HashSet<&Path> = batch.iter().map(|e| e.key.path.as_path()).collect();
    let ours = Ours { ledger, link_dir, ids: OnceCell::new() };

    let mut active: HashMap<String, Vec<ActiveFace>> = HashMap::new();
    for file in ledger.files.iter().filter(|f| f.state != FileState::Removing && !in_batch.contains(f.path.as_path())) {
        let paired = file.faces.len() == file.postscript.len();
        for (i, name) in file.postscript.iter().enumerate().filter(|(_, n)| !n.is_empty()) {
            let face = if paired { file.faces.get(i).copied() } else { None };
            active.entry(name.to_lowercase()).or_default().push(ActiveFace { path: file.path.clone(), face });
        }
    }

    let mut out = Conflicts::default();
    let mut groups: Vec<(String, Vec<BatchFace>)> = Vec::new();
    let mut group_of: HashMap<String, usize> = HashMap::new();
    for entry in &batch {
        let path = &entry.key.path;
        for face in &entry.faces {
            let Some(postscript) = face.postscript_name.as_deref().filter(|n| !n.is_empty()) else { continue };
            let name = postscript.to_lowercase();
            let finding = |conflict| Finding { path: path.clone(), face: face.id, postscript: postscript.to_owned(), conflict };

            let others = installed.named(&name, &ours);
            if let Some(same) = others.iter().find(|o| o.face == Some(face.id)) {
                out.faces.push(finding(Conflict::Installed(same.clone())));
                continue;
            }
            if let Some(shipped) = others.iter().find(|o| o.origin == Origin::OsShipped) {
                out.faces.push(finding(Conflict::OsShipped(shipped.clone())));
                continue;
            }
            if !others.is_empty() {
                let remembered = others.iter().all(|o| remembered(ledger, face.id, o));
                out.faces.push(finding(Conflict::WithInstalled { others, remembered }));
            }
            let mine: Vec<ActiveFace> = active.get(&name).into_iter().flatten().filter(|a| a.face != Some(face.id)).cloned().collect();
            if !mine.is_empty() {
                out.faces.push(finding(Conflict::WithActive(mine)));
            }

            let this = BatchFace { path: path.clone(), index: face.index, face: face.id };
            match group_of.get(&name).and_then(|&i| groups.get_mut(i)) {
                Some((_, faces)) => faces.push(this),
                None => {
                    group_of.insert(name, groups.len());
                    groups.push((postscript.to_owned(), vec![this]));
                }
            }
        }
    }

    for (postscript, mut faces) in groups {
        let mut seen = HashSet::new();
        faces.retain(|f| seen.insert(f.face));
        if faces.iter().map(|f| &f.path).collect::<HashSet<_>>().len() < 2 {
            continue;
        }
        let mut ranked: Vec<(Option<i32>, Option<SystemTime>, BatchFace)> =
            faces.into_iter().map(|f| (revision(&f.path, f.index), modified(&f.path), f)).collect();
        ranked.sort_by_key(|r| std::cmp::Reverse((r.0, r.1)));
        out.clashes.push(Clash { postscript, faces: ranked.into_iter().map(|r| r.2).collect() });
    }
    out
}

/// Whether the user chose to activate `face` anyway over `other`, as its file is now.
fn remembered(ledger: &Ledger, face: FaceId, other: &InstalledFace) -> bool {
    let mut choices = ledger.choices.iter().filter(|c| c.face == face && c.path == other.path).peekable();
    if choices.peek().is_none() {
        return false;
    }
    let Some(sha256) = sha256_file(&other.path) else { return false };
    choices.any(|c| c.sha256 == sha256)
}

/// The ledger's record of "activate anyway" for `face` over `other`; `None` when its file can't
/// be read.
pub fn choice(face: FaceId, other: &InstalledFace) -> Option<Choice> {
    Some(Choice { face, path: other.path.clone(), sha256: sha256_file(&other.path)?, extra: Map::new() })
}

/// `head.fontRevision` of face `index` of the file, as its 16.16 bits.
fn revision(path: &Path, index: u32) -> Option<i32> {
    let data = craft_font_library::font_bytes(path).ok()?;
    let font = skrifa::FontRef::from_index(&data, index).ok()?;
    font.head().ok().map(|h| h.font_revision().to_bits())
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The version string (name ID 5) of `face` in the file at `path`, for showing both sides of a
/// conflict.
pub fn version(path: &Path, face: FaceId) -> Option<String> {
    read_file(path)?.faces.into_iter().find(|f| f.id == face)?.version
}

#[cfg(test)]
mod tests;
