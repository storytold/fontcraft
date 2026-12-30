//! Finding the font files in the library's folders and reading their faces.

use std::collections::HashSet;
use std::fs::DirEntry;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::font_catalog::{Catalog, FaceInfo, FontData, Limits, Source, read_faces};
use serde::{Deserialize, Serialize};

use crate::check::{self, Check};
use crate::face::{FaceFlags, ScannedFace};
use crate::id::{FileKey, ReadAt, Sfnt, Stamp};
use crate::traits;
use crate::unnamed::{is_unnamed, name_by_file, with_unnamed};
use crate::webfont::{WebFont, font_bytes};

/// How deep a walk goes below a library folder.
const MAX_DEPTH: usize = 12;

/// One font file as a scan read it. A file that isn't a readable font has no faces, so it is not
/// read again until it changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    /// The file and its stamp when it was read.
    pub key: FileKey,
    /// Its faces in file order, named instances after their font's own face.
    pub faces: Vec<ScannedFace>,
    /// Its faces' [`ScannedFace::traits`] are filled in: [`analyze_file`] ran on it, or there was
    /// nothing to analyze.
    pub analyzed: bool,
    /// What [`crate::check`] found in the file, for a web font as [`Check::for_web_font`] has it; `None` until it is analyzed, and for a suitcase
    /// or a file with no readable font.
    pub check: Option<Check>,
}

/// The extensions of the font files the library reads, web fonts among them, besides suitcases.
pub const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc", "otc", "woff", "woff2"];

/// Whether `path` names a font file the library reads by its extension ([`FONT_EXTENSIONS`]).
pub fn has_font_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| FONT_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// What a walk of the library's folders found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The font files, each once, in the order of the folders and then by path.
    pub files: Vec<PathBuf>,
    /// Every folder listed, the roots included: their modification times tell a poll when to walk
    /// again.
    pub dirs: Vec<PathBuf>,
    /// The roots that are missing or can't be read.
    pub unavailable: Vec<PathBuf>,
}

/// The font files in `roots` and their subfolders, down to 12 levels. Hidden files and folders are
/// skipped unless `show_hidden`; unfinished saves always are. A link is followed only when it
/// leads to a place inside its own root.
pub fn walk(roots: &[PathBuf], show_hidden: bool) -> Found {
    walk_until(roots, show_hidden, &|| false).unwrap_or_default()
}

/// [`walk`], given up as soon as `stop` says so (between entries): `None` then, since a part of
/// a walk would read as files gone.
pub(crate) fn walk_until(roots: &[PathBuf], show_hidden: bool, stop: &dyn Fn() -> bool) -> Option<Found> {
    let mut walk = Walk { seen: HashSet::new(), found: Found::default(), show_hidden, stop, stopped: false };
    for root in roots {
        if walk.stopping() {
            return None;
        }
        match std::fs::canonicalize(root) {
            Ok(real) if real.is_dir() => walk.dir(root, &real, 0),
            _ => walk.found.unavailable.push(root.clone()),
        }
    }
    (!walk.stopping()).then_some(walk.found)
}

/// Reads every font file in `roots`, hidden ones left out: [`walk`] then [`read_file`], in the
/// walk's order.
pub fn scan(roots: &[PathBuf]) -> Vec<FileEntry> {
    walk(roots, false).files.iter().filter_map(|path| read_file(path)).collect()
}

/// The faces of the font file at `path` (a web font's from the plain font it holds); `None` when
/// it is missing or not a regular file. A font without a family name has the file's name without
/// its extension as its family. A damaged font gives an entry without faces, and a warning in the
/// log.
pub fn read_file(path: &Path) -> Option<FileEntry> {
    let key = FileKey::at(path)?;
    // A suitcase's faces are analyzed as they are read, while their `sfnt` resources are loaded.
    let suitcase = suitcase(path);
    let faces = if suitcase {
        suitcase_faces(read_faces(path, Source::User))
    } else if WebFont::of_file(path).is_some() {
        web_font_faces(path)
    } else {
        let infos = read_faces(path, Source::User);
        std::fs::File::open(path).map(|mut file| faces_of(&mut file, infos, path)).unwrap_or_default()
    };
    if faces.is_empty() {
        log::warn!("{}: no readable font in it", path.display());
    }
    let analyzed = suitcase || faces.is_empty();
    Some(FileEntry { key, faces, analyzed, check: None })
}

/// `entry` with its faces' traits ([`traits::analyze`]) and the file's [`check::check`] read from its file, a slower read than
/// [`read_file`]'s, so a scan does it after the files are listed. `None` when the file can't be
/// read or is no longer the one `entry` was read from; a face that can't be analyzed keeps `None`.
pub fn analyze_file(entry: &FileEntry) -> Option<FileEntry> {
    if entry.analyzed {
        return Some(entry.clone());
    }
    let path = &entry.key.path;
    let data = font_bytes(path).ok()?;
    let web = WebFont::of_file(path).is_some();
    if Stamp::at(path) != Some(entry.key.stamp) {
        return None;
    }
    let faces = entry.faces.iter().map(|face| ScannedFace { traits: traits::analyze(&data, face.index, face), ..face.clone() }).collect();
    let check = check::check(&data);
    Some(FileEntry { key: entry.key.clone(), faces, analyzed: true, check: Some(if web { check.for_web_font() } else { check }) })
}

/// The faces `infos` names of the font file or collection `font` reads, and those without a family
/// name, named after the file at `path`.
fn faces_of(font: &mut impl ReadAt, infos: Vec<FaceInfo>, path: &Path) -> Vec<ScannedFace> {
    let mut faces = faces_as_named(font, infos);
    name_by_file(&mut faces, path);
    faces
}

/// The faces of the plain font or collection `font`, those without a family name not named yet
/// ([`name_by_file`]).
pub(crate) fn plain_faces(font: &[u8]) -> Vec<ScannedFace> {
    // The catalog only reads the faces of the bytes here; it scans nothing.
    let infos = Catalog::of_files(Vec::new()).add_bytes(font.to_vec(), Source::User, &Limits::default()).unwrap_or_default();
    faces_as_named(&mut &*font, infos)
}

fn faces_as_named(font: &mut impl ReadAt, infos: Vec<FaceInfo>) -> Vec<ScannedFace> {
    let infos = with_unnamed(font, infos);
    let mut read: Option<(u32, Option<Sfnt>)> = None;
    let mut faces = Vec::with_capacity(infos.len());
    for info in infos {
        // A file's faces come in index order, each followed by its named instances.
        if read.as_ref().is_none_or(|(index, _)| *index != info.index) {
            read = Some((info.index, Sfnt::read(font, info.index)));
        }
        let Some((_, Some(sfnt))) = &read else { continue };
        let id = sfnt.face_id(&info.variations, info.postscript_name.as_deref());
        faces.push(ScannedFace::new(info, id, sfnt.name_table()));
    }
    faces
}

/// A web font's faces, read from the plain font it holds; none when it can't be unpacked.
fn web_font_faces(path: &Path) -> Vec<ScannedFace> {
    let data = match font_bytes(path) {
        Ok(data) => data,
        Err(e) => {
            log::warn!("{}: {e}", path.display());
            return Vec::new();
        }
    };
    let mut faces = plain_faces(&data);
    for face in &mut faces {
        face.flags = face.flags.with(FaceFlags::FILE_NAMED, is_unnamed(face));
    }
    name_by_file(&mut faces, path);
    faces
}

/// A suitcase font's faces, each identified by the bytes of its `sfnt` resource.
fn suitcase_faces(infos: Vec<FaceInfo>) -> Vec<ScannedFace> {
    // The catalog only reads a suitcase's resource here; it scans nothing.
    let loader = Catalog::of_files(Vec::new());
    let mut faces = Vec::with_capacity(infos.len());
    let mut read: Option<(u32, Option<(Sfnt, FontData)>)> = None;
    for info in infos {
        if read.as_ref().is_none_or(|(index, _)| *index != info.index) {
            read = Some((info.index, loader.load(&info).ok().and_then(|font| Some((Sfnt::of_bytes(&font.bytes)?, font)))));
        }
        let Some((_, Some((sfnt, font)))) = &read else { continue };
        let id = sfnt.face_id(&info.variations, info.postscript_name.as_deref());
        let mut face = ScannedFace::new(info, id, sfnt.name_table());
        face.traits = traits::analyze(&font.bytes, font.index, &face);
        faces.push(face);
    }
    faces
}

/// Whether the file at `path` is a Mac suitcase font: an empty data fork and fonts in its resource
/// fork.
fn suitcase(path: &Path) -> bool {
    cfg!(target_os = "macos")
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0)
        && std::fs::metadata(path.join("..namedfork/rsrc")).is_ok_and(|m| m.len() > 0)
}

/// The staging files of unfinished saves.
fn unfinished(entry: &DirEntry) -> bool {
    entry.file_name().to_string_lossy().ends_with(".craft_tmp")
}

/// Hidden files and folders: a name that starts with a dot, or the system's hidden mark.
fn hidden(entry: &DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if entry.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0) {
            return true;
        }
    }
    entry.file_name().to_string_lossy().starts_with('.')
}

struct Walk<'a> {
    /// The real paths of the folders and files met, so links that lead back are read once.
    seen: HashSet<Arc<Path>>,
    found: Found,
    /// Hidden files and folders are listed too.
    show_hidden: bool,
    stop: &'a dyn Fn() -> bool,
    stopped: bool,
}

impl Walk<'_> {
    fn stopping(&mut self) -> bool {
        self.stopped = self.stopped || (self.stop)();
        self.stopped
    }

    /// Lists `dir`, inside the root whose real path is `root`.
    fn dir(&mut self, dir: &Path, root: &Path, depth: usize) {
        if self.stopping() {
            return;
        }
        let Ok(real_dir) = std::fs::canonicalize(dir) else { return };
        if !self.seen.insert(real_dir.as_path().into()) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            if depth == 0 {
                self.found.unavailable.push(dir.to_path_buf());
            }
            return;
        };
        self.found.dirs.push(dir.to_path_buf());
        let mut items: Vec<(PathBuf, bool)> = Vec::new();
        for entry in entries.flatten() {
            if self.stopping() {
                return;
            }
            if unfinished(&entry) || (!self.show_hidden && hidden(&entry)) {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            let real = if kind.is_symlink() {
                match std::fs::canonicalize(&path) {
                    Ok(real) if real.starts_with(root) => Some(real),
                    _ => continue,
                }
            } else {
                None
            };
            // A link is followed to what it leads to; any other entry's listing has what it is.
            let meta = if kind.is_symlink() { std::fs::metadata(&path) } else { entry.metadata() };
            let Ok(meta) = meta else { continue };
            if meta.is_dir() {
                items.push((path, true));
            } else if meta.is_file() && (has_font_extension(&path) || suitcase(&path)) {
                // A file that is no link is where its folder really is: resolving each one is the
                // slow part of a walk on Windows.
                let real = real.unwrap_or_else(|| real_dir.join(entry.file_name()));
                if self.seen.insert(real.into()) {
                    items.push((path, false));
                }
            }
        }
        items.sort();
        for (path, is_dir) in items {
            if !is_dir {
                self.found.files.push(path);
            } else if depth < MAX_DEPTH {
                self.dir(&path, root, depth + 1);
            }
        }
    }
}
