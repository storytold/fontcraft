//! Font identity: a face's [`FaceId`] by content and a font file's [`FileKey`] by place and stamp.

use std::fmt;
use std::fs::Metadata;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use skrifa::raw::{FontData, FontRead, TableDirectory};
use xxhash_rust::xxh3::{Xxh3, xxh3_64, xxh3_128};

/// One font face, by its content: the same face in two folders, or renamed, has one id; a face
/// whose tables change gets a new one. User data (collections, tags, favourites) refers to faces
/// only by this id. Stored as 32 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FaceId(pub u128);

impl fmt::Display for FaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl fmt::Debug for FaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FaceId({self})")
    }
}

/// The text isn't 32 hex digits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadFaceId;

impl fmt::Display for BadFaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a face id is 32 hex digits")
    }
}

impl std::error::Error for BadFaceId {}

impl FromStr for FaceId {
    type Err = BadFaceId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(BadFaceId);
        }
        u128::from_str_radix(s, 16).map(FaceId).map_err(|_| BadFaceId)
    }
}

impl Serialize for FaceId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for FaceId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// A font file as a scan saw it: a different stamp at the same path means the file has to be read
/// again.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileKey {
    /// Where the file is.
    #[serde(with = "path_bytes")]
    pub path: PathBuf,
    /// Its length, modification time and identity when it was read.
    pub stamp: Stamp,
}

impl FileKey {
    /// The key of the regular file at `path` now; `None` when it is missing or not a file.
    pub fn at(path: &Path) -> Option<FileKey> {
        Stamp::at(path).map(|stamp| FileKey { path: path.to_path_buf(), stamp })
    }
}

/// A path as the system's own bytes, so a name that isn't valid UTF-8 serializes too: Unix bytes,
/// Windows UTF-16 code units (little-endian).
pub mod path_bytes {
    use std::fmt;
    use std::path::{Path, PathBuf};

    use serde::de::{self, SeqAccess, Visitor};
    use serde::{Deserializer, Serializer};

    /// Writes `path` as bytes.
    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&to_bytes(path))
    }

    /// Reads a path written by [`serialize`].
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        deserializer.deserialize_byte_buf(BytesVisitor)
    }

    /// The path's bytes as [`serialize`] writes them.
    #[cfg(unix)]
    pub fn to_bytes(path: &Path) -> Vec<u8> {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }

    /// The path [`to_bytes`] gave these bytes for; `None` when they aren't one on this system.
    #[cfg(unix)]
    pub fn from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }

    #[cfg(windows)]
    pub fn to_bytes(path: &Path) -> Vec<u8> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().flat_map(u16::to_le_bytes).collect()
    }

    #[cfg(windows)]
    pub fn from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let (pairs, rest) = bytes.as_chunks::<2>();
        if !rest.is_empty() {
            return None;
        }
        let wide: Vec<u16> = pairs.iter().map(|&p| u16::from_le_bytes(p)).collect();
        Some(PathBuf::from(std::ffi::OsString::from_wide(&wide)))
    }

    #[cfg(not(any(unix, windows)))]
    pub fn to_bytes(path: &Path) -> Vec<u8> {
        path.to_string_lossy().into_owned().into_bytes()
    }

    #[cfg(not(any(unix, windows)))]
    pub fn from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
        String::from_utf8(bytes).ok().map(PathBuf::from)
    }

    struct BytesVisitor;

    impl<'de> Visitor<'de> for BytesVisitor {
        type Value = PathBuf;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a path as bytes")
        }

        fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<PathBuf, E> {
            self.visit_byte_buf(v.to_vec())
        }

        fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<PathBuf, E> {
            from_bytes(v).ok_or_else(|| E::custom("not a path of this system"))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<PathBuf, A::Error> {
            let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(b) = seq.next_element::<u8>()? {
                bytes.push(b);
            }
            self.visit_byte_buf(bytes)
        }
    }
}

/// One version of a file, told apart without reading it: the facts `craft::platform::watch::FileStamp`
/// uses, in a form the library's index cache can store. Besides the length and modification time
/// it holds what the platform adds (Unix: device, inode and change time; Windows: creation and
/// last-write times), since the modification time alone is coarse on some drives and a rebuild can
/// keep the length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp {
    /// The length in bytes.
    pub len: u64,
    /// The modification time in nanoseconds since 1970 (negative before); `None` where the file
    /// system keeps none.
    pub modified: Option<i128>,
    /// The platform's identity and change fields.
    pub platform: [u64; 4],
}

impl Stamp {
    /// The stamp of a file from its metadata.
    pub fn of(meta: &Metadata) -> Stamp {
        #[cfg(unix)]
        let platform = {
            use std::os::unix::fs::MetadataExt;
            [meta.dev(), meta.ino(), meta.ctime().cast_unsigned(), meta.ctime_nsec().cast_unsigned()]
        };
        // Stable std gives Windows no change time or file index, so a same-length rewrite that
        // keeps its last-write time is missed until its length or times change.
        #[cfg(windows)]
        let platform = {
            use std::os::windows::fs::MetadataExt;
            [meta.creation_time(), meta.last_write_time(), 0, 0]
        };
        #[cfg(not(any(unix, windows)))]
        let platform = [0; 4];
        let modified = meta.modified().ok().map(|t| match t.duration_since(UNIX_EPOCH) {
            Ok(after) => i128::try_from(after.as_nanos()).unwrap_or(i128::MAX),
            Err(before) => i128::try_from(before.duration().as_nanos()).map_or(i128::MIN, |n| -n),
        });
        Stamp { len: meta.len(), modified, platform }
    }

    /// The stamp with a platform field no file has ([`Stamp::of`]: a change time has under 10^9
    /// nanoseconds, and elsewhere the field is 0), so its file is read again however often the
    /// stamp is saved before. The length and the modification time still show.
    pub(crate) fn outdated(self) -> Stamp {
        let [a, b, c, _] = self.platform;
        Stamp { platform: [a, b, c, u64::MAX], ..self }
    }

    /// Whether this is an [`Stamp::outdated`] one of a file whose length and modification time are
    /// still those of `now`: the contents are those last read, whatever its permissions are.
    pub(crate) fn is_outdated_for(&self, now: &Stamp) -> bool {
        self.platform[3] == u64::MAX && (self.len, self.modified) == (now.len, now.modified)
    }

    /// The regular file at `path` now, following links; `None` when it is missing, not a file or
    /// can't be read.
    pub fn at(path: &Path) -> Option<Stamp> {
        std::fs::metadata(path).ok().filter(Metadata::is_file).map(|m| Stamp::of(&m))
    }
}

/// The largest table read.
pub(crate) const MAX_TABLE: u32 = 1 << 20;

/// Reads parts of a font: a file on disk, or a font in memory.
pub(crate) trait ReadAt {
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>>;
}

impl ReadAt for std::fs::File {
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0; len];
        self.seek(SeekFrom::Start(offset)).ok()?;
        self.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

impl ReadAt for &[u8] {
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let start = usize::try_from(offset).ok()?;
        self.get(start..start.checked_add(len)?).map(<[u8]>::to_vec)
    }
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).and_then(|s| s.try_into().ok()).map(u32::from_be_bytes)
}

/// One table of a font, as its table directory has it.
pub(crate) struct Table {
    pub(crate) tag: [u8; 4],
    pub(crate) checksum: u32,
    pub(crate) offset: u32,
    pub(crate) len: u32,
}

/// The version and the tables, in tag order, of face `index` of the font file or collection `font`
/// reads.
pub(crate) fn directory(font: &mut impl ReadAt, index: u32) -> Option<([u8; 4], Vec<Table>)> {
    let header = font.read_at(0, 12)?;
    let start = if header.starts_with(b"ttcf") {
        if index >= be32(&header, 8)? {
            return None;
        }
        be32(&font.read_at(12 + 4 * u64::from(index), 4)?, 0)?
    } else if index == 0 {
        0
    } else {
        return None;
    };
    let tables = usize::from(u16::from_be_bytes(font.read_at(start.into(), 12)?.get(4..6)?.try_into().ok()?));
    let dir = font.read_at(start.into(), 12 + 16 * tables)?;
    let version: [u8; 4] = dir.get(..4)?.try_into().ok()?;
    let dir = TableDirectory::read(FontData::new(&dir)).ok()?;
    let mut tables: Vec<Table> = dir
        .table_records()
        .iter()
        .map(|r| Table { tag: r.tag().to_be_bytes(), checksum: r.checksum(), offset: r.offset(), len: r.length() })
        .collect();
    tables.sort_by_key(|t| t.tag);
    Some((version, tables))
}

/// What a face's id is made from, read from its font: the table directory, `head`'s checksum
/// adjustment when the directory has no checksums, and the `name` table (which also gives the
/// face's metadata).
pub(crate) struct Sfnt {
    /// Tag, checksum and length of each table, in tag order.
    records: Vec<([u8; 4], u32, u32)>,
    /// `head.checkSumAdjustment`, read only when every checksum is zero.
    adjustment: Option<u32>,
    name: Option<Vec<u8>>,
    /// A hash of the whole font, for a font with no file of its own (a suitcase's `sfnt` resource).
    content: Option<u128>,
}

impl Sfnt {
    /// Face `index` of the font file or collection `font` reads.
    pub(crate) fn read(font: &mut impl ReadAt, index: u32) -> Option<Sfnt> {
        let (_, tables) = directory(font, index)?;
        let find = |tag: &[u8; 4]| tables.iter().find(|t| &t.tag == tag);
        let name = find(b"name").filter(|t| t.len <= MAX_TABLE).and_then(|t| font.read_at(t.offset.into(), t.len as usize));
        let adjustment = if tables.iter().all(|t| t.checksum == 0) {
            find(b"head").and_then(|t| font.read_at(u64::from(t.offset) + 8, 4)).and_then(|b| be32(&b, 0))
        } else {
            None
        };
        Some(Sfnt { records: tables.iter().map(|t| (t.tag, t.checksum, t.len)).collect(), adjustment, name, content: None })
    }

    /// The single font `bytes`, identified by its whole content.
    pub(crate) fn of_bytes(bytes: &[u8]) -> Option<Sfnt> {
        let mut sfnt = Sfnt::read(&mut &*bytes, 0)?;
        sfnt.content = Some(xxh3_128(bytes));
        Some(sfnt)
    }

    /// The `name` table's bytes, when the font has one of a readable size.
    pub(crate) fn name_table(&self) -> Option<&[u8]> {
        self.name.as_deref()
    }

    /// The id of the face, or of its named instance at `variations`, called `postscript`.
    pub(crate) fn face_id(&self, variations: &[([u8; 4], f32)], postscript: Option<&str>) -> FaceId {
        let mut h = Xxh3::new();
        if let Some(content) = self.content {
            h.update(&content.to_be_bytes());
        } else {
            for (tag, sum, len) in &self.records {
                h.update(tag);
                h.update(&sum.to_be_bytes());
                h.update(&len.to_be_bytes());
            }
            // Some tools write no checksums: tell their fonts apart by what does change with an edit.
            if self.records.iter().all(|r| r.1 == 0) {
                h.update(&self.adjustment.unwrap_or(0).to_be_bytes());
                h.update(&xxh3_64(self.name.as_deref().unwrap_or_default()).to_be_bytes());
            }
        }
        h.update(&(variations.len() as u64).to_be_bytes());
        for (tag, value) in variations {
            h.update(tag);
            h.update(&value.to_bits().to_be_bytes());
        }
        match postscript {
            Some(name) => {
                h.update(&[1]);
                h.update(name.as_bytes());
            }
            None => h.update(&[0]),
        }
        FaceId(h.digest128())
    }
}
