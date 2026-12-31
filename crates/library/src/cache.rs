//! The library's index cache: what the last scans read, so a start shows the library at once and
//! reads again only the files whose [`crate::Stamp`] changed.
//!
//! The file is a 20-byte header (magic, format version, xxh3-64 of the body, all little-endian)
//! and a postcard body. A file that fails any check is not used.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64;

use crate::face::Origin;
use crate::id::{FaceId, path_bytes};
use crate::scan::FileEntry;
use crate::snapshot::Replaced;
use crate::unnamed::blank;

/// The cache file's name, in the app's cache folder.
pub const FILE_NAME: &str = "library-index.v1.bin";

const MAGIC: &[u8; 8] = b"CFLIBIDX";
const VERSION: u32 = 11;
/// The version whose files were read without the faces that have no family name, and whose web fonts
/// short of names count as damaged. Its layout is that of [`VERSION`], and all of it is kept; the
/// files this can concern are read again ([`reads_differently`]).
const WITHOUT_UNNAMED: u32 = 10;
const HEADER: usize = 20;

/// What the cache holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    /// Every file as it was last read, the library's and the installed ones, each with the stamp it
    /// had then, or one no file has when it has to be read again.
    pub files: Vec<FileEntry>,
    /// The installed font files as the app last listed them.
    pub installed: Vec<InstalledFile>,
    /// The day the library first saw each face, in days since 1970-01-01.
    pub first_seen: HashMap<FaceId, u32>,
    /// The last face seen at each place, kept after its file goes or stops reading as a font, so
    /// a face that changed while the app was closed, or through a delete and copy, is still
    /// found replaced.
    pub placed: Vec<PlacedFace>,
    /// Replacements the app has not yet confirmed applied to its marks and saved.
    pub replaced: Vec<Replaced>,
}

/// The face last seen at one place: a file, a face index in it and a PostScript name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedFace {
    #[serde(with = "path_bytes")]
    pub path: PathBuf,
    pub index: u32,
    pub postscript_name: Option<String>,
    pub id: FaceId,
}

/// An installed font file and where it came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledFile {
    #[serde(with = "path_bytes")]
    pub path: PathBuf,
    pub origin: Origin,
}

/// Why a cache file can't be used.
#[derive(Debug)]
pub enum CacheError {
    /// There is no cache file.
    Missing,
    /// It can't be read.
    Io(io::Error),
    /// It is not a cache of this format: another file, another version, or cut short.
    Header,
    /// Its body doesn't match its checksum.
    Checksum,
    /// Its body can't be decoded.
    Decode(postcard::Error),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CacheError::Missing => f.write_str("no cache file"),
            CacheError::Io(e) => write!(f, "can't read the cache: {e}"),
            CacheError::Header => f.write_str("not a library index of this version"),
            CacheError::Checksum => f.write_str("the cache's checksum doesn't match"),
            CacheError::Decode(e) => write!(f, "can't decode the cache: {e}"),
        }
    }
}

impl std::error::Error for CacheError {}

/// The index in the cache file at `path`. A file that has to be read again has a stamp no file has;
/// until then its faces are those last read.
pub fn read(path: &Path) -> Result<Index, CacheError> {
    let bytes = std::fs::read(path).map_err(|e| if e.kind() == io::ErrorKind::NotFound { CacheError::Missing } else { CacheError::Io(e) })?;
    let (header, body) = bytes.split_at_checked(HEADER).ok_or(CacheError::Header)?;
    let field = |at: usize| header.get(at..at + 4).and_then(|b| <[u8; 4]>::try_from(b).ok());
    let version = field(8).map(u32::from_le_bytes);
    if header.get(..8) != Some(MAGIC.as_slice()) || !matches!(version, Some(VERSION | WITHOUT_UNNAMED)) {
        return Err(CacheError::Header);
    }
    let sum = header.get(12..20).and_then(|b| <[u8; 8]>::try_from(b).ok()).map(u64::from_le_bytes);
    if sum != Some(xxh3_64(body)) {
        return Err(CacheError::Checksum);
    }
    let mut index: Index = postcard::from_bytes(body).map_err(CacheError::Decode)?;
    if version == Some(WITHOUT_UNNAMED) {
        for entry in index.files.iter_mut().filter(|entry| reads_differently(entry)) {
            entry.key.stamp = entry.key.stamp.outdated();
        }
    }
    Ok(index)
}

/// Whether the file of `entry` has to be read again after [`WITHOUT_UNNAMED`]. It can hold a face
/// without a family name that the entry doesn't show: it lists no face, a face with a blank family,
/// or it can be a collection, by its extension or by a face past the first: a web font can be a WOFF2
/// collection whichever of the two web font extensions it has. Or it is called damaged for its names
/// only, which a web font isn't. A collection named as a plain single font that lists only its first
/// face isn't told from one.
fn reads_differently(entry: &FileEntry) -> bool {
    let collection = |extension: &str| ["ttc", "otc", "woff", "woff2"].iter().any(|c| extension.eq_ignore_ascii_case(c));
    entry.faces.is_empty()
        || entry.faces.iter().any(|face| face.index > 0 || blank(&face.family))
        || entry.key.path.extension().and_then(|e| e.to_str()).is_some_and(collection)
        || entry.check.as_ref().is_some_and(|check| check.is_damaged() && !check.clone().for_web_font().is_damaged())
}

/// Writes `index` to the cache file at `path`, replacing it whole or not at all.
pub fn write(path: &Path, index: &Index) -> io::Result<()> {
    let files: Vec<&FileEntry> = index.files.iter().collect();
    write_parts(
        path,
        &IndexRef { files: &files, installed: &index.installed, first_seen: &index.first_seen, placed: &index.placed, replaced: &index.replaced },
    )
}

/// [`Index`] as borrowed parts: the same encoding, without copying the entries.
#[derive(Serialize)]
pub(crate) struct IndexRef<'a> {
    pub(crate) files: &'a [&'a FileEntry],
    pub(crate) installed: &'a [InstalledFile],
    pub(crate) first_seen: &'a HashMap<FaceId, u32>,
    pub(crate) placed: &'a [PlacedFace],
    pub(crate) replaced: &'a [Replaced],
}

/// Writes an [`Index`] given as parts.
pub(crate) fn write_parts(path: &Path, index: &IndexRef<'_>) -> io::Result<()> {
    let body = postcard::to_stdvec(index).map_err(io::Error::other)?;
    let mut bytes = Vec::with_capacity(HEADER + body.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&xxh3_64(&body).to_le_bytes());
    bytes.extend_from_slice(&body);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    craft::atomic::atomic_write(path, &bytes)
}

/// The cache at `path` for a start; `None` when there is none or it can't be used. A file that
/// can't be used is logged and removed.
pub(crate) fn load(path: &Path) -> Option<Index> {
    match read(path) {
        Ok(index) => Some(index),
        Err(CacheError::Missing) => None,
        Err(e) => {
            log::warn!("{}: {e}; reading every font again", path.display());
            if let Err(e) = std::fs::remove_file(path) {
                log::warn!("{}: can't remove it: {e}", path.display());
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Check, Issue};
    use crate::face::{FaceFlags, ScannedFace};
    use crate::id::{FileKey, Stamp};

    /// The entry of a file `name` with a face at `index` of each family of `faces`.
    fn entry(name: &str, faces: &[(u32, &str)]) -> FileEntry {
        let face = |&(index, family): &(u32, &str)| ScannedFace {
            id: FaceId(u128::from(index)),
            index,
            family: family.to_owned(),
            localized_families: Vec::new(),
            style: "Regular".to_owned(),
            postscript_name: None,
            weight: 400.0,
            width: 100.0,
            variations: Vec::new(),
            flags: FaceFlags::default(),
            version: None,
            designer: None,
            manufacturer: None,
            traits: None,
        };
        let stamp = Stamp { len: 10, modified: Some(20), platform: [1, 2, 3, 4] };
        FileEntry {
            key: FileKey { path: PathBuf::from("/fonts").join(name), stamp },
            faces: faces.iter().map(face).collect(),
            analyzed: true,
            check: None,
        }
    }

    #[test]
    fn an_index_from_before_unnamed_fonts_keeps_every_entry_and_reads_again_those_that_can_hide_one() {
        let checked = |name: &str, issue: Issue| FileEntry { check: Some(Check::Damaged(vec![issue])), ..entry(name, &[(0, "Named")]) };
        let cases = [
            (entry("Named.ttf", &[(0, "Named")]), false),
            // A web font that can be a collection.
            (entry("Named.woff", &[(0, "Named")]), true),
            (entry("Left out.woff", &[]), true),
            (entry("Spaces.ttf", &[(0, " ")]), true),
            (entry("Collection.TTC", &[(0, "Named")]), true),
            (entry("Collection.woff2", &[(0, "Named")]), true),
            (entry("Named as one font.ttf", &[(0, "Named"), (1, "Named")]), true),
            (checked("Short of names.woff", Issue::NoPostScriptName), true),
            (checked("Damaged.ttf", Issue::BadMagic), false),
        ];
        let path = std::env::temp_dir().join(format!("craft-library-cache-{}.bin", std::process::id()));
        let index = Index {
            files: cases.iter().map(|(entry, _)| entry.clone()).collect(),
            first_seen: HashMap::from([(FaceId(7), 20_000)]),
            ..Index::default()
        };
        write(&path, &index).unwrap();
        let current = read(&path).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[8..12].copy_from_slice(&WITHOUT_UNNAMED.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        let before = read(&path).unwrap();
        // Saved in this version before the files were read, it still has them read again.
        write(&path, &before).unwrap();
        let saved = read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(current, index);
        assert_eq!(saved, before);
        for (read, (entry, again)) in before.files.iter().zip(&cases) {
            assert_eq!(read.key.stamp != entry.key.stamp, *again, "{}", entry.key.path.display());
        }
        let mut stamped = before;
        for (read, (entry, _)) in stamped.files.iter_mut().zip(&cases) {
            assert_eq!((read.key.stamp.len, read.key.stamp.modified), (entry.key.stamp.len, entry.key.stamp.modified));
            read.key.stamp = entry.key.stamp;
        }
        assert_eq!(stamped, index, "only stamps differ");
    }
}
