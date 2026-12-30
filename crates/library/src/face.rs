//! What the library knows about a face: [`ScannedFace`] as a scan read it from one file, and the
//! compact [`FaceRecord`] a [`crate::Snapshot`] keeps per [`FaceId`].

use std::fmt;
use std::sync::Arc;

use craft::font_catalog::{FaceInfo, Outlines};
use serde::{Deserialize, Serialize};
use skrifa::raw::tables::name::{Name, NameRecord};
use skrifa::raw::types::NameId;
use skrifa::raw::{FontData, FontRead};

use crate::id::FaceId;
use crate::traits::Traits;

/// Yes/no facts about a face.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FaceFlags(pub u8);

impl FaceFlags {
    /// Italic or oblique.
    pub const ITALIC: FaceFlags = FaceFlags(1);
    /// The font has variation axes.
    pub const VARIABLE: FaceFlags = FaceFlags(1 << 1);
    /// A named instance of a variable font, not the font's own default face.
    pub const INSTANCE: FaceFlags = FaceFlags(1 << 2);
    /// The `post` table marks the face fixed-pitch.
    pub const FIXED_PITCH: FaceFlags = FaceFlags(1 << 3);
    /// PostScript (`CFF ` or `CFF2`) outlines.
    pub const POSTSCRIPT_OUTLINES: FaceFlags = FaceFlags(1 << 4);
    /// Another face in the library has the same PostScript name (or style) in the same family:
    /// another version of this one. Set by [`crate::Snapshot::build`].
    pub const VERSIONS: FaceFlags = FaceFlags(1 << 5);
    /// In a web font without a family name: the family is made from the file's name, and the plain
    /// copy the web font is activated as gets it ([`crate::plain_copy`]). A plain font without a
    /// family name is activated as it is, so it doesn't have this.
    pub const FILE_NAMED: FaceFlags = FaceFlags(1 << 6);
    /// A named instance without a PostScript name of its own in a font without a family name: the one
    /// it has here is made from the file's name.
    pub const FILE_POSTSCRIPT: FaceFlags = FaceFlags(1 << 7);

    /// Whether every flag of `other` is set.
    pub fn contains(self, other: FaceFlags) -> bool {
        self.0 & other.0 == other.0
    }

    /// `self` with the flags of `other` set when `on`.
    #[must_use]
    pub fn with(self, other: FaceFlags, on: bool) -> FaceFlags {
        if on { FaceFlags(self.0 | other.0) } else { self }
    }
}

impl fmt::Debug for FaceFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FaceFlags({:#08b})", self.0)
    }
}

/// Where an installed font came from: files the library reads besides its own folders'.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    /// Installed in the system's font folders.
    System,
    /// Installed by a font store.
    Store,
}

/// Where the copies of a face, or the faces of a family, are: a set of places.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Origins(pub u8);

impl Origins {
    /// In one of the library's folders.
    pub const LIBRARY: Origins = Origins(1);
    /// Installed in the system ([`Origin::System`]).
    pub const SYSTEM: Origins = Origins(1 << 1);
    /// Installed by a font store ([`Origin::Store`]).
    pub const STORE: Origins = Origins(1 << 2);

    /// The place of a file: installed from `origin`, else in the library.
    pub fn of(origin: Option<Origin>) -> Origins {
        match origin {
            None => Origins::LIBRARY,
            Some(Origin::System) => Origins::SYSTEM,
            Some(Origin::Store) => Origins::STORE,
        }
    }

    /// Whether every place of `other` is in the set.
    pub fn contains(self, other: Origins) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether some place of `other` is in the set.
    pub fn intersects(self, other: Origins) -> bool {
        self.0 & other.0 != 0
    }

    /// Both sets together.
    #[must_use]
    pub fn union(self, other: Origins) -> Origins {
        Origins(self.0 | other.0)
    }

    /// Something is in one of the library's folders.
    pub fn in_library(self) -> bool {
        self.contains(Origins::LIBRARY)
    }

    /// Something is installed, by the system or a font store.
    pub fn installed(self) -> bool {
        self.intersects(Origins::SYSTEM.union(Origins::STORE))
    }

    /// The place to name when nothing is in the library: [`Origin::Store`] when a font store
    /// installed something, else [`Origin::System`]; `None` when something is in the library or
    /// nothing is installed.
    pub fn label(self) -> Option<Origin> {
        if self.in_library() {
            None
        } else if self.contains(Origins::STORE) {
            Some(Origin::Store)
        } else if self.contains(Origins::SYSTEM) {
            Some(Origin::System)
        } else {
            None
        }
    }
}

impl fmt::Debug for Origins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Origins({:#05b})", self.0)
    }
}

/// One face of a font file as a scan read it: what a [`crate::Snapshot`] is built from, kept per
/// file so an unchanged file is not read again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScannedFace {
    /// The face's identity by content.
    pub id: FaceId,
    /// Its index in a collection (0 in a single font), or a suitcase font's `sfnt` resource.
    pub index: u32,
    /// The family (typographic, else legacy), in English when the font has it; the file's name
    /// without its extension when the font has none.
    pub family: String,
    /// The family's names in other languages.
    pub localized_families: Vec<String>,
    /// The style, or a named instance's subfamily name.
    pub style: String,
    /// The PostScript name, as documents name fonts.
    pub postscript_name: Option<String>,
    /// 1 to 1000; 400 is regular.
    pub weight: f32,
    /// Percent of normal; 100 is normal.
    pub width: f32,
    /// A named instance's axis settings (tag, user units); empty for a font's own face.
    pub variations: Vec<([u8; 4], f32)>,
    /// What else is true of it.
    pub flags: FaceFlags,
    /// The version string (name ID 5).
    pub version: Option<String>,
    /// The designer (name ID 9).
    pub designer: Option<String>,
    /// The manufacturer or foundry (name ID 8).
    pub manufacturer: Option<String>,
    /// What [`crate::analyze`] found; `None` until the file is analyzed, or when it can't be.
    pub traits: Option<Traits>,
}

impl ScannedFace {
    /// `info` with the id and the metadata read from its `name` table.
    pub(crate) fn new(info: FaceInfo, id: FaceId, name_table: Option<&[u8]>) -> ScannedFace {
        let name = name_table.and_then(|b| Name::read(FontData::new(b)).ok());
        let text = |id: NameId| name.as_ref().and_then(|n| name_string(n, id));
        let flags = FaceFlags::default()
            .with(FaceFlags::ITALIC, info.italic)
            .with(FaceFlags::VARIABLE, info.variable)
            .with(FaceFlags::INSTANCE, !info.variations.is_empty())
            .with(FaceFlags::FIXED_PITCH, info.fixed_pitch)
            .with(FaceFlags::POSTSCRIPT_OUTLINES, matches!(info.outlines, Outlines::Cff | Outlines::Cff2));
        ScannedFace {
            id,
            index: info.index,
            localized_families: info.localized_families.into_iter().map(|n| n.name).collect(),
            family: info.family,
            style: info.style,
            postscript_name: info.postscript_name,
            weight: info.weight,
            width: info.width,
            variations: info.variations,
            flags,
            version: text(NameId::VERSION_STRING),
            designer: text(NameId::DESIGNER),
            manufacturer: text(NameId::MANUFACTURER),
            traits: None,
        }
    }

    /// Whether this is in a [`FaceFlags::FILE_NAMED`] font and its PostScript name is made from the
    /// file's name too. The plain copy has another name for it.
    pub fn postscript_from_file(&self) -> bool {
        self.flags.contains(FaceFlags::FILE_NAMED.with(FaceFlags::FILE_POSTSCRIPT, true))
    }
}

/// A face's full name as the system shows it: the family, with the style unless it is regular.
pub fn full_name(family: &str, style: &str) -> String {
    let style = style.trim();
    if style.is_empty() || style.eq_ignore_ascii_case("regular") { family.to_owned() } else { format!("{family} {style}") }
}

/// The name `id` in English when the font has it, else in the first readable record.
fn name_string(name: &Name<'_>, id: NameId) -> Option<String> {
    let rank = |r: &NameRecord| match (r.platform_id(), r.encoding_id(), r.language_id()) {
        (3, 1 | 10, 0x409) => Some(0),
        (3, 1 | 10, _) => Some(2),
        (0, _, _) => Some(1),
        (1, 0, 0) => Some(3),
        _ => None,
    };
    let record = name.name_record().iter().filter(|r| r.name_id() == id).filter_map(|r| Some((rank(r)?, r))).min_by_key(|(rank, _)| *rank)?.1;
    let text: String = record.string(name.string_data()).ok()?.chars().collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// A family's name folded for grouping: letters and digits only, lower case, so `Source Sans 3`
/// and `SourceSans3` are one family. Under [`crate::Grouping::Styles`] it also names the style.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct FamilyKey(pub Arc<str>);

impl FamilyKey {
    /// The key of the family name `family`.
    pub fn of(family: &str) -> FamilyKey {
        FamilyKey(fold(family).into())
    }
}

pub(crate) fn fold(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Where one copy of a face is: a file of the [`crate::Snapshot`] and the face's place in it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FaceCopy {
    /// Index into [`crate::Snapshot::files`].
    pub file: u32,
    /// Index into that file's [`crate::FileEntry::faces`].
    pub face: u32,
}

/// One face of the library, however many copies of it there are. Its strings are shared with the
/// other faces of the snapshot.
#[derive(Clone, Debug)]
pub struct FaceRecord {
    /// The face's identity.
    pub id: FaceId,
    /// The scripts the face covers, a set of `traits::SCRIPT_*` bits; 0 until it is analyzed.
    pub scripts: u128,
    /// The style to show, from the preferred copy: a short name is spelled out
    /// ([`crate::style_names`]), so it can differ from [`ScannedFace::style`].
    pub style: Arc<str>,
    /// Index into [`crate::Snapshot::families`].
    pub family: u32,
    /// Where its copies start in [`crate::Snapshot::copies`]; the first is the preferred one.
    pub copies_start: u32,
    /// How many copies it has (at least one).
    pub copies_len: u32,
    /// The face's automatic tags, a set of `traits::TAG_*` bits; 0 until it is analyzed.
    pub auto_tags: u32,
    /// The day the library first saw the face, in days since 1970-01-01; 0 when not known.
    pub added_day: u32,
    /// 1 to 1000.
    pub weight: u16,
    /// Tenths of a percent of normal (1000 is normal).
    pub width: u16,
    /// What else is true of it.
    pub flags: FaceFlags,
    /// Where its copies are.
    pub origins: Origins,
}

impl FaceRecord {
    /// Some copy is in one of the library's folders, so activation can change it.
    pub fn in_library(&self) -> bool {
        self.origins.in_library()
    }

    /// Where it is installed from when it has no copy in the library; `None` when it has one.
    pub fn installed_origin(&self) -> Option<Origin> {
        self.origins.label()
    }
}
