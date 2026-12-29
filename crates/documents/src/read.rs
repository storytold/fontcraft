//! One document: its kind, its limits and its fonts.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use crate::{office, print};

/// The most bytes read of a document that has to be in memory whole.
const MAX_FILE: u64 = 256 << 20;
/// The most fonts one document may list; a real one names a few dozen.
const MAX_FONTS: usize = 500;
/// The longest font name kept, in bytes.
const MAX_NAME: usize = 256;

/// A font a document's text uses, by the names the document gives.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NeededFont {
    /// The family's name.
    pub family: Option<String>,
    /// The PostScript name of one style.
    pub postscript: Option<String>,
}

impl NeededFont {
    /// A font named by its family.
    pub(crate) fn family(name: impl Into<String>) -> NeededFont {
        NeededFont { family: Some(name.into()), postscript: None }
    }

    /// A font named by its PostScript name.
    pub(crate) fn postscript(name: impl Into<String>) -> NeededFont {
        NeededFont { family: None, postscript: Some(name.into()) }
    }

    /// The name to show: the family, else the PostScript name.
    pub fn name(&self) -> &str {
        self.family.as_deref().or(self.postscript.as_deref()).unwrap_or_default()
    }

    /// The font with its names trimmed; `None` when no usable name is left.
    fn clean(self) -> Option<NeededFont> {
        let usable = |name: String| {
            let name = name.trim_matches(|c: char| c.is_whitespace() || c == '\0');
            (!name.is_empty() && name.len() <= MAX_NAME && !name.chars().any(char::is_control)).then(|| name.to_owned())
        };
        let font = NeededFont { family: self.family.and_then(usable), postscript: self.postscript.and_then(usable) };
        (font.family.is_some() || font.postscript.is_some()).then_some(font)
    }
}

/// Why a document's fonts are not known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    /// The file is not one of the formats read.
    NotSupported,
    /// The format is read, but not this version of it, or this file leaves its fonts out.
    NotListed,
    /// The document has a password.
    Protected,
    /// The file, or what it lists, is larger than what is read.
    TooLarge,
    /// The system didn't give the file.
    Unreachable(String),
    /// The file doesn't hold what its format says.
    Damaged(String),
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unread::NotSupported => f.write_str("the format is not supported"),
            Unread::NotListed => f.write_str("the file doesn't say which fonts it uses in a way that can be read"),
            Unread::Protected => f.write_str("the document is protected by a password"),
            Unread::TooLarge => f.write_str("the file is too large"),
            Unread::Unreachable(why) => write!(f, "the file can't be opened: {why}"),
            Unread::Damaged(why) => write!(f, "the file is damaged: {why}"),
        }
    }
}

impl std::error::Error for Unread {}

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

/// The fonts the text of the document at `path` uses, each once, in order of name. It reads the
/// file, so call it off the window's thread.
pub fn read(path: &Path) -> Result<Vec<NeededFont>, Unread> {
    let kind = Kind::of(path).ok_or(Unread::NotSupported)?;
    // The readers don't panic by design; one that does all the same must not end the watcher.
    let found = catch_unwind(AssertUnwindSafe(|| fonts_of(kind, path))).unwrap_or_else(|_| Err(Unread::Damaged("its reader failed".to_owned())))?;
    let fonts: BTreeSet<NeededFont> = found.into_iter().filter_map(NeededFont::clean).collect();
    // Some of a document's fonts would look like all of them.
    if fonts.len() > MAX_FONTS { Err(Unread::TooLarge) } else { Ok(fonts.into_iter().collect()) }
}

fn fonts_of(kind: Kind, path: &Path) -> Result<Vec<NeededFont>, Unread> {
    match kind {
        Kind::Sheet => office::sheet(open(path)?),
        Kind::Slides => office::slides(open(path)?),
        Kind::OpenDocument => office::open_document(open(path)?),
        // Only the layers' records are read, so the size of the picture doesn't matter.
        Kind::Photoshop => print::photoshop(open(path)?),
        Kind::Idml => print::idml(open(path)?),
        Kind::Word => office::word(&whole(path)?),
        Kind::OldWord => office::old_word(&whole(path)?),
        Kind::OldSheet => office::old_sheet(&whole(path)?),
        Kind::OldSlides => office::old_slides(&whole(path)?),
        Kind::Rtf => office::rtf(&whole(path)?),
        Kind::Svg => print::svg(&whole(path)?),
        Kind::Pdf => print::pdf(whole(path)?),
        Kind::Illustrator => print::illustrator(&whole(path)?),
        Kind::InDesign => print::indesign(&whole(path)?),
        Kind::Affinity => print::affinity(&whole(path)?),
        Kind::Corel => print::corel(&whole(path)?),
    }
}

/// The regular file at `path`: a pipe or a device would keep the reader waiting.
fn open(path: &Path) -> Result<File, Unread> {
    let unreachable = |e: std::io::Error| Unread::Unreachable(e.to_string());
    if !std::fs::metadata(path).map_err(unreachable)?.is_file() {
        return Err(Unread::NotSupported);
    }
    File::open(path).map_err(unreachable)
}

/// The bytes of the file at `path`, at most [`MAX_FILE`] of them.
fn whole(path: &Path) -> Result<Vec<u8>, Unread> {
    let file = open(path)?;
    let mut bytes = Vec::new();
    // The file may grow while it is read, so what arrives counts, not the size it states.
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|e| Unread::Unreachable(e.to_string()))?;
    if bytes.len() as u64 > MAX_FILE { Err(Unread::TooLarge) } else { Ok(bytes) }
}

/// A reader's error as damage.
pub(crate) fn damaged(e: impl fmt::Display) -> Unread {
    Unread::Damaged(e.to_string())
}
