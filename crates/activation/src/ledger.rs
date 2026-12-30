//! The ledger: what the user wants active, and every file this app registered with the system,
//! in `activation.json` in the activation folder.
//!
//! The previous version is kept as `activation.json.bak`. A ledger that can't be read, or that a
//! newer version wrote, is never written over: [`LedgerStore::load`] says why, and the caller
//! stays read-only until the user restores the backup.

use std::io;
use std::path::{Path, PathBuf};

use craft_font_library::marks::Time;
use craft_font_library::{Check, FaceId, Stamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::backend::Artifact;

/// The ledger's file name in the activation folder.
pub const LEDGER: &str = "activation.json";
/// The previous version of the ledger, beside it.
pub const BACKUP: &str = "activation.json.bak";
/// Where [`LedgerStore::restore_backup`] moves an unreadable ledger.
pub const SET_ASIDE: &str = "activation.json.unreadable";
/// The ledger version this app reads and writes.
pub const VERSION: u32 = 1;
/// The most integrity results the ledger keeps.
pub const MAX_CHECKS: usize = 20_000;
/// A larger file is refused unread.
const MAX_BYTES: u64 = 64 << 20;

/// Everything the ledger holds. Fields this version doesn't know are kept in `extra`, at each
/// level, and written back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    /// [`VERSION`]: loading refuses any other.
    pub version: u32,
    /// The faces the user wants active.
    #[serde(default)]
    pub intents: Vec<Intent>,
    /// The files registered with the system, or on their way in or out; one entry per path.
    #[serde(default)]
    pub files: Vec<LedgerFile>,
    /// Integrity results by file sha256, oldest first. An entry this version can't read is
    /// dropped on load, so its file is checked again.
    #[serde(default, deserialize_with = "readable_checks")]
    pub checks: Vec<CheckEntry>,
    /// Conflicts the user chose to activate anyway.
    #[serde(default)]
    pub choices: Vec<Choice>,
    /// Fields of a later version.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Ledger {
    fn default() -> Self {
        Self { version: VERSION, intents: Vec::new(), files: Vec::new(), checks: Vec::new(), choices: Vec::new(), extra: Map::new() }
    }
}

/// A face the user wants active.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    /// The face.
    pub face: FaceId,
    /// When the user asked, in Unix seconds.
    pub since: Time,
    /// Fields of a later version.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Where a file is in the journal protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileState {
    /// About to be registered, or registered without the outcome written yet.
    Adding,
    /// Registered.
    Active,
    /// About to be unregistered, or unregistered without the outcome written yet.
    Removing,
}

/// One file registered with the system.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LedgerFile {
    /// The file, in place in the library.
    #[serde(with = "path_text")]
    pub path: PathBuf,
    /// Its sha256 when it was registered, lowercase hex.
    pub sha256: String,
    /// Its stamp when it was hashed: an equal stamp means the sha256 still holds.
    pub stamp: Stamp,
    /// Every face in the file, wanted or not.
    pub faces: Vec<FaceId>,
    /// The PostScript names of those faces, in the same order; empty for a face without one.
    pub postscript: Vec<String>,
    /// Where the file is in the journal protocol.
    pub state: FileState,
    /// What registering it left in the system.
    pub artifact: Artifact,
    /// Fields of a later version.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl LedgerFile {
    /// Whether `faces`, read from the content the record names, are its faces and more: the library
    /// lists faces it didn't when the file was registered. A list without one of the recorded faces
    /// is of a file that couldn't be read whole, and says nothing.
    pub(crate) fn lacks(&self, faces: &[FaceId]) -> bool {
        faces.len() > self.faces.len() && self.faces.iter().all(|face| faces.contains(face))
    }

    /// Every path the system may list the registration by: the library's file, the file registered
    /// for it (for a web font, the plain font unpacked from it) and the link to that.
    pub fn listed_as(&self) -> impl Iterator<Item = &Path> {
        let link = match &self.artifact {
            Artifact::Link { link, .. } => Some(link.as_path()),
            Artifact::Registry { .. } | Artifact::Session { .. } => None,
        };
        [self.path.as_path(), self.artifact.file()].into_iter().chain(link)
    }
}

/// A cached integrity result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckEntry {
    /// The checked file's sha256.
    pub sha256: String,
    /// The result.
    pub result: Check,
    /// Fields of a later version.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The ledger's checks, without the entries this version can't read (a result a later version
/// added): they are a cache, and a ledger must not become unreadable over one.
fn readable_checks<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<CheckEntry>, D::Error> {
    let entries = Vec::<Value>::deserialize(deserializer)?;
    Ok(entries.into_iter().filter_map(|e| serde_json::from_value(e).ok()).collect())
}

/// "Activate anyway" for one conflict, so a restore doesn't ask again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    /// The face activated.
    pub face: FaceId,
    /// The installed file it conflicts with, or the name of a kind of font
    /// ([`crate::conflicts::generic_choice`]).
    #[serde(with = "path_text")]
    pub path: PathBuf,
    /// That file's sha256: a new version of it asks again. Empty for the name of a kind.
    pub sha256: String,
    /// Fields of a later version.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Ledger {
    /// Whether the user wants `face` active.
    pub fn wants(&self, face: FaceId) -> bool {
        self.intents.iter().any(|i| i.face == face)
    }

    /// The entry for the file at `path`.
    pub fn file(&self, path: &Path) -> Option<&LedgerFile> {
        self.files.iter().find(|f| f.path == path)
    }

    /// The cached integrity result for a file with this sha256.
    pub fn check(&self, sha256: &str) -> Option<&Check> {
        self.checks.iter().rev().find(|c| c.sha256 == sha256).map(|c| &c.result)
    }

    /// Caches an integrity result, dropping the oldest past [`MAX_CHECKS`].
    pub fn remember_check(&mut self, sha256: &str, result: Check) {
        self.checks.retain(|c| c.sha256 != sha256);
        self.checks.push(CheckEntry { sha256: sha256.to_owned(), result, extra: Map::new() });
        let over = self.checks.len().saturating_sub(MAX_CHECKS);
        self.checks.drain(..over);
    }
}

/// Why the ledger can't be used: it is left as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// It isn't a ledger this app can read (the reason, for a log).
    Unreadable(String),
    /// A newer version of the app wrote it.
    Newer(u32),
}

/// The ledger file in the activation folder.
#[derive(Clone, Debug)]
pub struct LedgerStore {
    dir: PathBuf,
}

impl LedgerStore {
    /// The ledger in `dir`, the activation folder (`<data dir>/activation`).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The activation folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The ledger file's stamp now; `None` while there is none.
    pub fn stamp(&self) -> Option<Stamp> {
        Stamp::at(&self.dir.join(LEDGER))
    }

    /// Reads the ledger. No file and no backup is an empty ledger; a backup without the file is
    /// unusable, since a crash can't leave that.
    pub fn load(&self) -> Result<Ledger, Unusable> {
        let path = self.dir.join(LEDGER);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return if self.dir.join(BACKUP).exists() {
                    Err(Unusable::Unreadable(format!("{LEDGER} is missing beside its backup")))
                } else {
                    Ok(Ledger::default())
                };
            }
            Err(e) => return Err(Unusable::Unreadable(e.to_string())),
            Ok(meta) if !meta.is_file() => return Err(Unusable::Unreadable(format!("{LEDGER} is not a file"))),
            Ok(meta) if meta.len() > MAX_BYTES => return Err(Unusable::Unreadable(format!("{LEDGER} is larger than {MAX_BYTES} bytes"))),
            Ok(_) => {}
        }
        let bytes = std::fs::read(&path).map_err(|e| Unusable::Unreadable(e.to_string()))?;
        parse(&bytes)
    }

    /// Writes the ledger atomically, keeping the version it replaces as the backup.
    pub fn save(&self, ledger: &Ledger) -> io::Result<()> {
        let path = self.dir.join(LEDGER);
        let bytes = serde_json::to_vec_pretty(ledger).map_err(io::Error::other)?;
        match std::fs::read(&path) {
            Ok(old) if old != bytes => craft::atomic::atomic_write(&self.dir.join(BACKUP), &old)?,
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        craft::atomic::atomic_write(&path, &bytes)
    }

    /// Puts the backup in place of an unusable ledger, which is moved to [`SET_ASIDE`]; refused
    /// when the backup is unusable too.
    pub fn restore_backup(&self) -> Result<Ledger, Unusable> {
        let backup = std::fs::read(self.dir.join(BACKUP)).map_err(|e| Unusable::Unreadable(format!("{BACKUP}: {e}")))?;
        let ledger = parse(&backup)?;
        let path = self.dir.join(LEDGER);
        let unreadable = |e: io::Error| Unusable::Unreadable(e.to_string());
        match std::fs::read(&path) {
            Ok(old) => craft::atomic::atomic_write(&self.dir.join(SET_ASIDE), &old).map_err(unreadable)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(unreadable(e)),
        }
        craft::atomic::atomic_write(&path, &backup).map_err(unreadable)?;
        Ok(ledger)
    }
}

/// A ledger from its bytes, refusing other versions before reading the rest.
fn parse(bytes: &[u8]) -> Result<Ledger, Unusable> {
    #[derive(Deserialize)]
    struct Head {
        version: u32,
    }
    let head: Head = serde_json::from_slice(bytes).map_err(|e| Unusable::Unreadable(e.to_string()))?;
    if head.version > VERSION {
        return Err(Unusable::Newer(head.version));
    }
    if head.version != VERSION {
        return Err(Unusable::Unreadable(format!("unknown version {}", head.version)));
    }
    serde_json::from_slice(bytes).map_err(|e| Unusable::Unreadable(e.to_string()))
}

/// A path as text when it is valid Unicode, else as the system's bytes, so any path round-trips
/// and the usual ones stay readable.
pub(crate) mod path_text {
    use std::fmt;
    use std::path::{Path, PathBuf};

    use craft_font_library::id::path_bytes;
    use serde::de::{self, SeqAccess, Visitor};
    use serde::{Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(text) => serializer.serialize_str(text),
            None => path_bytes::serialize(path, serializer),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        deserializer.deserialize_any(PathVisitor)
    }

    struct PathVisitor;

    impl<'de> Visitor<'de> for PathVisitor {
        type Value = PathBuf;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a path as text or bytes")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<PathBuf, E> {
            Ok(PathBuf::from(v))
        }

        fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<PathBuf, E> {
            path_bytes::from_bytes(v.to_vec()).ok_or_else(|| E::custom("not a path of this system"))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<PathBuf, A::Error> {
            let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(b) = seq.next_element::<u8>()? {
                bytes.push(b);
            }
            self.visit_bytes(&bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_result_of_a_later_version_is_dropped_and_the_rest_kept() {
        let mut ledger = Ledger::default();
        ledger.remember_check("aa", Check::Ok);
        let mut json = serde_json::to_value(&ledger).unwrap();
        json["checks"].as_array_mut().unwrap().push(serde_json::json!({ "sha256": "bb", "result": { "Unknown": [] } }));
        let read = parse(&serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(read.check("aa"), Some(&Check::Ok));
        assert_eq!(read.check("bb"), None);
    }
}
