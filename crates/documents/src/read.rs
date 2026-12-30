//! One document: its kind, its limits and its fonts.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{office, print};

/// The most bytes of a document held in memory.
const MAX_FILE: u64 = 256 << 20;
/// The most fonts one document may list; a real one names a few dozen.
pub(crate) const MAX_FONTS: usize = 500;
/// The longest font name kept, in bytes.
const MAX_NAME: usize = 256;
/// How often a file another app holds is tried, and the time between.
const TRIES: u32 = 5;
const BETWEEN_TRIES: Duration = Duration::from_millis(300);

/// A font a document's text uses, by the names the document gives.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NeededFont {
    /// The family's name.
    pub family: Option<String>,
    /// The PostScript name of one style.
    pub postscript: Option<String>,
}

impl NeededFont {
    /// The name to show: the family, else the PostScript name.
    pub fn name(&self) -> &str {
        self.family.as_deref().or(self.postscript.as_deref()).unwrap_or_default()
    }

    /// Whether its names are ones the readers give.
    pub(crate) fn is_clean(&self) -> bool {
        let clean = |name: &Option<String>| name.as_deref().is_none_or(|name| usable(name) == Some(name));
        (self.family.is_some() || self.postscript.is_some()) && clean(&self.family) && clean(&self.postscript)
    }
}

/// `name` trimmed, when it can be a font's: short, and without control characters. A document may
/// repeat a name very often, so every name goes through here before it is copied.
pub(crate) fn usable(name: &str) -> Option<&str> {
    // Trimming a very long one would take its time each time.
    if name.len() > 4 * MAX_NAME {
        return None;
    }
    let name = name.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!name.is_empty() && name.len() <= MAX_NAME && !name.chars().any(char::is_control)).then_some(name)
}

/// Names of a document's fonts as they are read: each once, and no more than a document may list.
#[derive(Default)]
pub(crate) struct Names {
    names: BTreeSet<String>,
    /// There were more.
    over: bool,
}

impl Names {
    pub fn add(&mut self, name: &str) {
        let Some(name) = usable(name).filter(|name| !self.names.contains(*name)) else { return };
        if self.names.len() < MAX_FONTS {
            self.names.insert(name.to_owned());
        } else {
            self.over = true;
        }
    }

    pub fn extend<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        names.into_iter().for_each(|name| self.add(name));
    }

    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// The fonts of these families.
    pub fn families(&self) -> Fonts {
        self.fonts(|name| (Some(name), None))
    }

    /// The fonts with the family and PostScript name `of` gives for each name.
    pub fn fonts<'a>(&'a self, of: impl Fn(&'a str) -> (Option<&'a str>, Option<&'a str>)) -> Fonts {
        let mut fonts = Fonts { fonts: BTreeSet::new(), over: self.over };
        for (family, postscript) in self.names.iter().map(|name| of(name)) {
            fonts.add(family, postscript);
        }
        fonts
    }
}

/// A document's fonts as they are read, limited as [`Names`] are.
#[derive(Default)]
pub(crate) struct Fonts {
    fonts: BTreeSet<NeededFont>,
    over: bool,
}

impl Fonts {
    pub fn add(&mut self, family: Option<&str>, postscript: Option<&str>) {
        let name = |name: Option<&str>| name.and_then(usable).map(str::to_owned);
        let font = NeededFont { family: name(family), postscript: name(postscript) };
        if font == NeededFont::default() || self.fonts.contains(&font) {
            return;
        }
        if self.fonts.len() < MAX_FONTS {
            self.fonts.insert(font);
        } else {
            self.over = true;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty()
    }
}

/// Why a document's fonts are not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unread {
    /// The file is not one of the formats read.
    NotSupported,
    /// The format is read, but not this version of it, or this file leaves its fonts out.
    NotListed,
    /// The document has a password.
    Protected,
    /// The file, or what it lists, is larger than what is read.
    TooLarge,
    /// The file is only in the cloud: reading it would download it.
    InCloud,
    /// The system didn't give the file.
    Unreachable(String),
    /// The file doesn't hold what its format says.
    Damaged(String),
    /// Reading it took too much memory or time, or gave no usable answer.
    Stopped,
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unread::NotSupported => f.write_str("the format is not supported"),
            Unread::NotListed => f.write_str("the file doesn't say which fonts it uses in a way that can be read"),
            Unread::Protected => f.write_str("the document is protected by a password"),
            Unread::TooLarge => f.write_str("the file is too large"),
            Unread::InCloud => f.write_str("the file is only in the cloud"),
            Unread::Unreachable(why) => write!(f, "the file can't be opened: {why}"),
            Unread::Damaged(why) => write!(f, "the file is damaged: {why}"),
            Unread::Stopped => f.write_str("reading the file was given up"),
        }
    }
}

impl std::error::Error for Unread {}

/// The extensions of the documents read, for a file picker.
pub const EXTENSIONS: &[&str] = &[
    "docx", "docm", "dotx", "dotm", "xlsx", "xlsm", "xltx", "xltm", "pptx", "pptm", "potx", "potm", "ppsx", "ppsm", "odt", "ott", "ods", "ots",
    "odp", "otp", "odg", "otg", "doc", "dot", "xls", "xlt", "ppt", "pot", "pps", "rtf", "svg", "pdf", "ai", "idml", "indd", "indt", "psd", "psb",
    "af", "afdesign", "afphoto", "afpub", "cdr", "cdt",
];

/// The document formats read, by the file's extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// WordprocessingML (ECMA-376).
    Word,
    /// SpreadsheetML (ECMA-376).
    Sheet,
    /// PresentationML (ECMA-376).
    Slides,
    /// OpenDocument text, sheets, slides and drawings (OASIS ODF 1.3).
    OpenDocument,
    /// Word 97 to 2003 ([MS-DOC]).
    OldWord,
    /// Excel 97 to 2003 ([MS-XLS]).
    OldSheet,
    /// PowerPoint 97 to 2003 ([MS-PPT]).
    OldSlides,
    /// Rich Text Format.
    Rtf,
    /// Scalable Vector Graphics (W3C SVG 2).
    Svg,
    /// PDF (ISO 32000): the fonts it leaves out of the file.
    Pdf,
    /// Illustrator files that carry the font list of the XMP Paged-Text schema (ISO 16684).
    Illustrator,
    /// InDesign Markup Language.
    Idml,
    /// InDesign documents.
    InDesign,
    /// Photoshop documents.
    Photoshop,
    /// Affinity documents.
    Affinity,
    /// CorelDRAW drawings of versions 7 to 15.
    Corel,
}

impl Kind {
    /// The kind `path`'s extension names; `None` for a file that is no document read here.
    pub fn of(path: &Path) -> Option<Kind> {
        Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "docx" | "docm" | "dotx" | "dotm" => Kind::Word,
            "xlsx" | "xlsm" | "xltx" | "xltm" => Kind::Sheet,
            "pptx" | "pptm" | "potx" | "potm" | "ppsx" | "ppsm" => Kind::Slides,
            "odt" | "ott" | "ods" | "ots" | "odp" | "otp" | "odg" | "otg" => Kind::OpenDocument,
            "doc" | "dot" => Kind::OldWord,
            "xls" | "xlt" => Kind::OldSheet,
            "ppt" | "pot" | "pps" => Kind::OldSlides,
            "rtf" => Kind::Rtf,
            "svg" => Kind::Svg,
            "pdf" => Kind::Pdf,
            "ai" => Kind::Illustrator,
            "idml" => Kind::Idml,
            "indd" | "indt" => Kind::InDesign,
            "psd" | "psb" => Kind::Photoshop,
            "af" | "afdesign" | "afphoto" | "afpub" => Kind::Affinity,
            "cdr" | "cdt" => Kind::Corel,
            _ => return None,
        })
    }
}

/// The fonts the text of the document at `path` uses, each once, in order of name. A document is
/// hostile input and its reader may take any amount of memory and time or end the process, so the
/// app calls this only in a process of its own ([`crate::Reading`]).
pub fn read(path: &Path) -> Result<Vec<NeededFont>, Unread> {
    let kind = Kind::of(path).ok_or(Unread::NotSupported)?;
    let fonts = fonts_of(kind, load(path)?)?;
    if fonts.over { Err(Unread::TooLarge) } else { Ok(fonts.fonts.into_iter().collect()) }
}

fn fonts_of(kind: Kind, file: Held) -> Result<Fonts, Unread> {
    match kind {
        Kind::Sheet => office::sheet(file),
        Kind::Slides => office::slides(file),
        Kind::OpenDocument => office::open_document(file),
        Kind::Photoshop => print::photoshop(file),
        Kind::Idml => print::idml(file),
        Kind::Word => office::word(&file.whole()?),
        Kind::OldWord => office::old_word(&file.whole()?),
        Kind::OldSheet => office::old_sheet(&file.whole()?),
        Kind::OldSlides => office::old_slides(&file.whole()?),
        Kind::Rtf => office::rtf(&file.whole()?),
        Kind::Svg => print::svg(&file.whole()?),
        Kind::Pdf => print::pdf(file.whole()?),
        Kind::Illustrator => print::illustrator(&file.whole()?),
        Kind::InDesign => print::indesign(&file.whole()?),
        Kind::Affinity => print::affinity(&file.whole()?),
        Kind::Corel => print::corel(&file.whole()?),
    }
}

/// A document's bytes: in memory, with the file closed again, so that no other app finds it open.
/// One too large for that stays a file, for the formats of which only small parts are read, such as
/// a presentation with films or a picture of many layers.
pub(crate) enum Held {
    Memory(Cursor<Vec<u8>>),
    File(File),
}

impl Held {
    fn whole(self) -> Result<Vec<u8>, Unread> {
        match self {
            Held::Memory(bytes) => Ok(bytes.into_inner()),
            Held::File(_) => Err(Unread::TooLarge),
        }
    }
}

impl Read for Held {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match self {
            Held::Memory(bytes) => bytes.read(into),
            Held::File(file) => file.read(into),
        }
    }
}

impl Seek for Held {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Held::Memory(bytes) => bytes.seek(to),
            Held::File(file) => file.seek(to),
        }
    }
}

/// The document at `path`. An app that saves it may hold it for a moment, so it is tried again.
fn load(path: &Path) -> Result<Held, Unread> {
    let mut tries = 1;
    loop {
        match load_once(path) {
            Err(e) if is_held(&e) && tries < TRIES => {
                tries += 1;
                std::thread::sleep(BETWEEN_TRIES);
            }
            loaded => return loaded.map_err(|e| Unread::Unreachable(e.to_string()))?,
        }
    }
}

fn load_once(path: &Path) -> io::Result<Result<Held, Unread>> {
    let about = std::fs::metadata(path)?;
    // A pipe or a device would keep the reader waiting.
    if !about.is_file() {
        return Ok(Err(Unread::NotSupported));
    }
    if is_in_cloud(&about) {
        return Ok(Err(Unread::InCloud));
    }
    let mut file = File::open(path)?;
    if about.len() <= MAX_FILE {
        // At once, as growing to it takes up to twice the memory.
        let mut bytes = Vec::with_capacity(about.len() as usize + 1);
        // The file may grow while it is read, so what arrives counts, not the size it states.
        file.by_ref().take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 <= MAX_FILE {
            return Ok(Ok(Held::Memory(Cursor::new(bytes))));
        }
        file.seek(SeekFrom::Start(0))?;
    }
    Ok(Ok(Held::File(file)))
}

/// Whether another app keeps the file to itself: `ERROR_SHARING_VIOLATION` or
/// `ERROR_LOCK_VIOLATION`.
fn is_held(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// Whether the system would first have to download the file.
#[cfg(windows)]
fn is_in_cloud(about: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    /// `FILE_ATTRIBUTE_OFFLINE`, `FILE_ATTRIBUTE_RECALL_ON_OPEN` and
    /// `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`.
    const ELSEWHERE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
    about.file_attributes() & ELSEWHERE != 0
}

/// Whether the system would first have to download the file.
#[cfg(target_os = "macos")]
fn is_in_cloud(about: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt as _;
    /// `SF_DATALESS`.
    const ELSEWHERE: u32 = 0x4000_0000;
    about.st_flags() & ELSEWHERE != 0
}

#[cfg(not(any(windows, target_os = "macos")))]
fn is_in_cloud(_: &std::fs::Metadata) -> bool {
    false
}

/// A reader's error as damage.
pub(crate) fn damaged(e: impl fmt::Display) -> Unread {
    Unread::Damaged(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file picker offers every kind of document that is read.
    #[test]
    fn the_extensions_listed_are_those_of_documents() {
        assert!(EXTENSIONS.iter().all(|extension| Kind::of(Path::new(&format!("a.{extension}"))).is_some()));
    }
}
