//! Names for web fonts that lack them. Web fonts often come without a `name` table, or without a
//! PostScript name, and a system can't register such a font. A web font is registered as a plain
//! copy ([`plain_copy`]), and the copy gets the names the font lacks: the family and style the
//! library shows, and a full name and a PostScript name made from them. The web font itself is only
//! read. The same web font under the same file name gives the same copy, byte for byte.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use skrifa::raw::tables::name::{Encoding, Name};
use skrifa::raw::{FontData, FontRead};
use skrifa::{FontRef, MetadataProvider, NamedInstance};

use crate::check::{MAX_FACES, is_postscript_name, names_damaged, word_sum};
use crate::face::full_name;
use crate::id::{FaceId, Sfnt, Table, directory};
use crate::scan::plain_faces;
use crate::unnamed::{blank, face_count, file_name, is_unnamed, name_by_file};
use crate::webfont::{WebFont, font_bytes, settle_adjustment, unpack};

const FAMILY: u16 = 1;
const STYLE: u16 = 2;
const FULL_NAME: u16 = 4;
const POSTSCRIPT: u16 = 6;
const TYPOGRAPHIC_FAMILY: u16 = 16;
const TYPOGRAPHIC_STYLE: u16 = 17;
/// What the PostScript names of a variable font's instances start with.
const POSTSCRIPT_PREFIX: u16 = 25;
/// The names a system registers and lists a font by, which are kept first.
const NEEDED: [u16; 7] = [FAMILY, STYLE, FULL_NAME, POSTSCRIPT, TYPOGRAPHIC_FAMILY, TYPOGRAPHIC_STYLE, POSTSCRIPT_PREFIX];
/// Name IDs from here on are the font's own to give, to its named instances for one.
const FIRST_OWN: u16 = 256;

/// The Windows platform, whose names every system reads.
const WINDOWS: u16 = 3;
const ENGLISH: u16 = 0x0409;

/// The styles that a legacy family (ID 1) can have.
const LEGACY_STYLES: [&str; 4] = ["Regular", "Bold", "Italic", "Bold Italic"];

/// The most bytes of names kept from one font: a damaged table can name the same bytes for each of
/// its records.
const MAX_KEPT: usize = 1 << 20;
/// The most language tags kept from one font.
const MAX_TAGS: usize = 256;
/// The most named instances given names in one font.
const MAX_INSTANCES: usize = 256;
/// The most axes whose values name an instance.
const MAX_AXES: usize = 64;
/// The most characters of a name that is added.
const MAX_ADDED: usize = 512;
/// The most characters a PostScript name takes from the family and from the style, which leaves
/// room for the 8 digits and the hyphen in the 63 it can have.
const POSTSCRIPT_FAMILY: usize = 30;
const POSTSCRIPT_STYLE: usize = 24;

/// The plain font to register for the web font `data`, the file at `path`: the font it holds, with
/// the names it lacks when its names are damaged ([`crate::Issue::in_names`]) or give no family. A
/// name the font has and that is valid stays. A web font with good names gives the font it holds
/// as it is ([`unpack`]), and so does data that is no web font. An error when it can't be unpacked
/// or its tables can't be laid out again.
pub fn plain_copy(data: Vec<u8>, path: &Path) -> io::Result<Vec<u8>> {
    let web = WebFont::of(&data).is_some();
    let font = unpack(data)?;
    if !web {
        return Ok(font);
    }
    let copy = named_tables(&font, path).and_then(|named| match named.as_slice() {
        [] => Some(font),
        [(_, name)] if !font.starts_with(b"ttcf") => with_names(&font, name),
        named => with_names_in_collection(font, named),
    });
    copy.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the font's names can't be added"))
}

/// The new `name` table of each face of `font` that lacks names, by its index, among the faces
/// [`crate::check`] looks at. `None` when one can't be made.
fn named_tables(font: &[u8], path: &Path) -> Option<Vec<(u32, Vec<u8>)>> {
    let mut faces = plain_faces(font);
    let unnamed: HashSet<u32> = faces.iter().filter(|face| is_unnamed(face)).map(|face| face.index).collect();
    name_by_file(&mut faces, path);
    let mut named = Vec::new();
    for index in (0..face_count(&mut &*font)).take(MAX_FACES) {
        let Some((_, tables)) = directory(&mut &*font, index) else { continue };
        let table = tables.iter().find(|table| table.tag == *b"name").and_then(|table| bytes_of(font, table));
        if !unnamed.contains(&index) && !names_damaged(table) {
            continue;
        }
        // The font's own face comes before its named instances. The library doesn't list a face
        // with outlines it can't draw, which can be in a collection with others.
        let identity = match faces.iter().find(|face| face.index == index) {
            Some(face) => Identity { family: face.family.clone(), style: face.style.clone(), id: face.id },
            None => {
                let Some(sfnt) = Sfnt::read(&mut &*font, index) else { continue };
                Identity { family: format!("{} {}", file_name(path), index + 1), style: String::new(), id: sfnt.face_id(&[], None) }
            }
        };
        named.push((index, name_table(table, &identity, &instances(font, index))?));
    }
    Some(named)
}

fn bytes_of<'a>(font: &'a [u8], table: &Table) -> Option<&'a [u8]> {
    let start = table.offset as usize;
    font.get(start..start.checked_add(table.len as usize)?)
}

/// What a face's names are made from: the family and style the library shows, and its id.
struct Identity {
    family: String,
    style: String,
    id: FaceId,
}

/// A named instance of a variable font: the IDs of its style and PostScript name, and a style for
/// it made from its axis values; `None` when they are the font's defaults.
struct Instance {
    style: u16,
    postscript: Option<u16>,
    values: Option<String>,
}

/// The named instances of face `index` of `font`; empty for a font that doesn't vary.
fn instances(font: &[u8], index: u32) -> Vec<Instance> {
    let Ok(font) = FontRef::from_index(font, index) else { return Vec::new() };
    let axes: Vec<(String, f32)> = font.axes().iter().take(MAX_AXES).map(|axis| (axis.tag().to_string(), axis.default_value())).collect();
    let read = |instance: NamedInstance<'_>| {
        let values: Vec<f32> = instance.user_coords().take(axes.len()).collect();
        let default = axes.iter().zip(&values).all(|((_, default), value)| default == value);
        let named = axes.iter().zip(&values).map(|((tag, _), value)| format!("{} {}", tag.trim(), (value * 100.0).round() / 100.0));
        Instance {
            style: instance.subfamily_name_id().to_u16(),
            postscript: instance.postscript_name_id().map(|id| id.to_u16()).filter(|id| *id != u16::MAX),
            values: (!default).then(|| named.collect::<Vec<_>>().join(" ")),
        }
    };
    font.named_instances().iter().take(MAX_INSTANCES).map(read).collect()
}

/// One name of a `name` table.
struct Record<'a> {
    platform: u16,
    encoding: u16,
    language: u16,
    id: u16,
    bytes: Cow<'a, [u8]>,
    /// The name; `None` in an encoding that isn't read here.
    text: Option<String>,
}

/// The names of a font that are kept, and its language tags.
#[derive(Default)]
struct Names<'a> {
    records: Vec<Record<'a>>,
    tags: Vec<&'a [u8]>,
}

impl<'a> Names<'a> {
    /// The names in `table`, but those that are blank or run past its end and PostScript names a
    /// font can't have; none when it can't be read.
    fn read(table: Option<&'a [u8]>) -> Names<'a> {
        let Some(name) = table.and_then(|table| Name::read(FontData::new(table)).ok()) else { return Names::default() };
        let strings = name.string_data().as_bytes();
        let part = |at: u32, len: u16| strings.get(at as usize..at as usize + usize::from(len));
        let mut left = MAX_KEPT;
        let mut records = Vec::new();
        for record in name.name_record() {
            let Some(bytes) = part(record.string_offset().to_u32(), record.length()) else { continue };
            let Some(rest) = left.checked_sub(bytes.len()) else { break };
            left = rest;
            let (platform, encoding, id) = (record.platform_id(), record.encoding_id(), record.name_id().to_u16());
            let readable = Encoding::new(platform, encoding) != Encoding::Unknown;
            let text = record.string(name.string_data()).ok().filter(|_| readable).map(|text| text.chars().collect::<String>());
            let valid = match &text {
                Some(text) => !blank(text) && (id != POSTSCRIPT || is_postscript_name(text)),
                None => !bytes.is_empty() && id != POSTSCRIPT,
            };
            if valid {
                records.push(Record { platform, encoding, language: record.language_id(), id, bytes: bytes.into(), text });
            }
        }
        let tags = name.lang_tag_record().unwrap_or_default().iter().take(MAX_TAGS);
        let tags = tags.map(|tag| part(tag.lang_tag_offset().to_u32(), tag.length()).unwrap_or_default()).collect();
        Names { records, tags }
    }

    fn has(&self, id: u16) -> bool {
        self.records.iter().any(|record| record.id == id)
    }

    /// The name `id`: in English when the font has it so, as the library shows it, and else for
    /// Windows.
    fn text(&self, id: u16) -> Option<&str> {
        let english = |record: &Record<'_>| record.language == if record.platform == WINDOWS { ENGLISH } else { 0 };
        let rank = |record: &Record<'_>| (!english(record), record.platform != WINDOWS);
        let texts = self.records.iter().filter(|record| record.id == id).filter_map(|record| Some((rank(record), record.text.as_deref()?)));
        texts.min_by_key(|(rank, _)| *rank).map(|(_, text)| text.trim())
    }

    /// Adds the name `id` for Windows in English, unless the font has one for Windows.
    fn add(&mut self, id: u16, text: &str) {
        if self.records.iter().any(|record| record.id == id && record.platform == WINDOWS && record.text.is_some()) {
            return;
        }
        let text: String = text.chars().take(MAX_ADDED).collect();
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        self.records.push(Record { platform: WINDOWS, encoding: 1, language: ENGLISH, id, bytes: bytes.into(), text: Some(text) });
    }

    /// The table of these names, whose first `kept` records are the font's own. The added ones are
    /// laid out first, so when the format's 16-bit offsets leave no room for all, some of the
    /// font's own are left out, those it isn't registered by ([`NEEDED`]) before the others.
    fn table(mut self, kept: usize) -> Option<Vec<u8>> {
        let tags_len = if self.tags.is_empty() { 0 } else { 2 + 4 * self.tags.len() };
        let most = (usize::from(u16::MAX) - 6 - tags_len) / 12;
        let mut strings = Strings::default();
        let in_order = self.records.iter().skip(kept).chain(self.records.iter().take(kept));
        let all_fit = self.records.len() <= most && in_order.map(|record| strings.place(&record.bytes)).all(|placed| placed.is_some());
        // Names that all fit stay in their order, so a font's copy is the same as an earlier version made.
        if !all_fit && let Some(own) = self.records.get_mut(..kept) {
            own.sort_by_key(|record| !NEEDED.contains(&record.id));
        }
        self.records.rotate_left(kept);
        self.records.truncate(most);
        let mut strings = Strings::default();
        let mut records: Vec<[u16; 6]> = Vec::with_capacity(self.records.len());
        for record in &self.records {
            if let Some((len, at)) = strings.place(&record.bytes) {
                records.push([record.platform, record.encoding, record.language, record.id, len, at]);
            }
        }
        let tags: Vec<(u16, u16)> = self.tags.iter().map(|tag| strings.place(tag).unwrap_or_default()).collect();
        // The format's order: by platform, encoding, language and name ID.
        records.sort_unstable();

        let storage = u16::try_from(6 + 12 * records.len() + tags_len).ok()?;
        let mut values = vec![u16::from(!tags.is_empty()), u16::try_from(records.len()).ok()?, storage];
        values.extend(records.iter().flatten());
        if !tags.is_empty() {
            values.push(u16::try_from(tags.len()).ok()?);
            values.extend(tags.iter().flat_map(|(len, at)| [len, at]));
        }
        let mut table: Vec<u8> = values.into_iter().flat_map(u16::to_be_bytes).collect();
        table.extend(strings.bytes);
        Some(table)
    }
}

/// The strings of a `name` table, each there once.
#[derive(Default)]
struct Strings<'a> {
    bytes: Vec<u8>,
    placed: HashMap<&'a [u8], u16>,
}

impl<'a> Strings<'a> {
    /// The length of `text` and where it is, added unless it is there; `None` when an offset can't
    /// reach it.
    fn place(&mut self, text: &'a [u8]) -> Option<(u16, u16)> {
        let len = u16::try_from(text.len()).ok()?;
        if let Some(at) = self.placed.get(text) {
            return Some((len, *at));
        }
        let at = u16::try_from(self.bytes.len()).ok()?;
        self.bytes.extend_from_slice(text);
        self.placed.insert(text, at);
        Some((len, at))
    }
}

/// The legacy style (ID 2) of the copy of a font with `names` and the style `style`: the font's own,
/// else `style` when a legacy family can have it.
fn legacy_style(names: &Names<'_>, style: &str) -> String {
    let legacy = LEGACY_STYLES.iter().any(|name| name.eq_ignore_ascii_case(style));
    names.text(STYLE).map_or_else(|| if legacy { style.to_owned() } else { "Regular".to_owned() }, str::to_owned)
}

/// The full name of its own that the plain copy ([`plain_copy`]) of the web font at `path` keeps, for
/// its face `index`, one that has no family name. `None` when the copy gets a name made from its family
/// and `style`, as the full name or the legacy family, and when the file can't be read.
pub fn kept_full_name(path: &Path, index: u32, style: &str) -> Option<String> {
    let font = font_bytes(path).ok()?;
    let (_, tables) = directory(&mut font.as_slice(), index)?;
    let names = Names::read(tables.iter().find(|table| table.tag == *b"name").and_then(|table| bytes_of(&font, table)));
    names.text(FULL_NAME).filter(|_| legacy_style(&names, style) == style).map(str::to_owned)
}

/// The names of a font that has the `name` table `table`, with those it lacks added.
fn name_table(table: Option<&[u8]>, identity: &Identity, instances: &[Instance]) -> Option<Vec<u8>> {
    let mut names = Names::read(table);
    let kept = names.records.len();
    let family = identity.family.as_str();
    let style = if blank(&identity.style) { "Regular" } else { identity.style.as_str() };
    let own = |id: u16| names.text(id).map(str::to_owned);

    // A legacy family has four styles at most: with any other, the style goes into its name, and the
    // typographic names say what the family and the style are.
    let legacy_style = legacy_style(&names, style);
    let legacy_family = own(FAMILY).unwrap_or_else(|| if legacy_style == style { family.to_owned() } else { full_name(family, style) });
    let full = own(FULL_NAME).unwrap_or_else(|| full_name(family, style));
    let prefix = postscript_prefix(family, identity.id);
    let postscript = own(POSTSCRIPT).unwrap_or_else(|| postscript_name(&prefix, style));

    for (id, text) in [(FAMILY, &legacy_family), (STYLE, &legacy_style), (FULL_NAME, &full), (POSTSCRIPT, &postscript)] {
        names.add(id, text);
    }
    if legacy_family != family && !names.has(TYPOGRAPHIC_FAMILY) {
        names.add(TYPOGRAPHIC_FAMILY, family);
    }
    if legacy_style != style && !names.has(TYPOGRAPHIC_STYLE) {
        names.add(TYPOGRAPHIC_STYLE, style);
    }
    if !instances.is_empty() && !names.has(POSTSCRIPT_PREFIX) {
        names.add(POSTSCRIPT_PREFIX, &prefix);
    }
    for (number, instance) in instances.iter().enumerate() {
        if (instance.style == TYPOGRAPHIC_STYLE || instance.style >= FIRST_OWN) && !names.has(instance.style) {
            names.add(instance.style, instance.values.as_deref().filter(|_| instance.style >= FIRST_OWN).unwrap_or(style));
        }
        if let Some(id) = instance.postscript.filter(|id| *id >= FIRST_OWN && !names.has(*id)) {
            // The number tells apart instances whose styles have the same ASCII letters, or none.
            let name = postscript_name(&prefix, &format!("{number:03}{}", names.text(instance.style).unwrap_or(style)));
            names.add(id, &name);
        }
    }
    names.table(kept)
}

/// The start of the PostScript names made up for a font of `family`: its letters and digits that are
/// ASCII, or `WebFont` without any, and 8 digits of the face's `id`. The id is made from the font's
/// content, so two fonts whose files have one name get different PostScript names, and a font keeps
/// its own when its file is packed again.
fn postscript_prefix(family: &str, id: FaceId) -> String {
    let letters = letters(family, POSTSCRIPT_FAMILY);
    format!("{}{:08x}", if letters.is_empty() { "WebFont" } else { letters.as_str() }, id.0 >> 96)
}

/// `prefix`, with `style` after a hyphen when it has ASCII letters or digits.
fn postscript_name(prefix: &str, style: &str) -> String {
    let style = letters(style, POSTSCRIPT_STYLE);
    if style.is_empty() { prefix.to_owned() } else { format!("{prefix}-{style}") }
}

/// The first `most` ASCII letters and digits of `text`.
fn letters(text: &str, most: usize) -> String {
    text.chars().filter(char::is_ascii_alphanumeric).take(most).collect()
}

/// A table's tag, checksum, offset and length, as a table directory has them.
type TableRecord = ([u8; 4], u32, u32, u32);

/// The table directory of a font with `records`.
fn table_directory(version: [u8; 4], mut records: Vec<TableRecord>) -> Option<Vec<u8>> {
    records.sort_by_key(|record| record.0);
    let count = u16::try_from(records.len()).ok()?;
    let selector = count.checked_ilog2()?;
    let range = 16u16.checked_shl(selector).filter(|range| range >> selector == 16)?;
    let mut out = version.to_vec();
    for value in [count, range, u16::try_from(selector).ok()?, count.checked_mul(16)?.checked_sub(range)?] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    for (tag, sum, offset, len) in records {
        out.extend_from_slice(&tag);
        for value in [sum, offset, len] {
            out.extend_from_slice(&value.to_be_bytes());
        }
    }
    Some(out)
}

/// Whether a font with new names keeps the table `tag`: its signature (`DSIG`) no longer fits.
fn keeps(tag: [u8; 4]) -> bool {
    tag != *b"name" && tag != *b"DSIG"
}

/// The single font `font` with the `name` table `name` in place of its own.
fn with_names(font: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    let (version, mut tables) = directory(&mut &*font, 0)?;
    tables.retain(|table| keeps(table.tag));
    tables.sort_by_key(|table| table.offset);
    // Tables that share bytes would be written once for each.
    if tables.iter().map(|table| u64::from(table.len)).sum::<u64>() > font.len() as u64 {
        return None;
    }
    let mut parts = Vec::with_capacity(tables.len() + 1);
    for table in &tables {
        parts.push((table.tag, table.checksum, bytes_of(font, table)?));
    }
    parts.push((*b"name", word_sum(name), name));

    let start = 12 + 16 * parts.len();
    let mut body: Vec<u8> = Vec::with_capacity(font.len() + name.len());
    let mut records = Vec::with_capacity(parts.len());
    for (tag, sum, bytes) in parts {
        records.push((tag, sum, u32::try_from(start + body.len()).ok()?, u32::try_from(bytes.len()).ok()?));
        body.extend_from_slice(bytes);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    let mut out = table_directory(version, records)?;
    out.extend(body);
    settle_adjustment(&mut out);
    Some(out)
}

/// The collection `font` with the `name` tables `named`, each for the face at its index. They go to
/// the end, each with a new table directory for its face, since faces can share tables and even a
/// directory; the rest stays where it is.
fn with_names_in_collection(mut font: Vec<u8>, named: &[(u32, Vec<u8>)]) -> Option<Vec<u8>> {
    for (index, name) in named {
        let (version, tables) = directory(&mut font.as_slice(), *index)?;
        let mut records: Vec<TableRecord> =
            tables.iter().filter(|table| keeps(table.tag)).map(|table| (table.tag, table.checksum, table.offset, table.len)).collect();
        font.resize(font.len().next_multiple_of(4), 0);
        records.push((*b"name", word_sum(name), u32::try_from(font.len()).ok()?, u32::try_from(name.len()).ok()?));
        font.extend_from_slice(name);
        font.resize(font.len().next_multiple_of(4), 0);
        let start = u32::try_from(font.len()).ok()?;
        font.extend(table_directory(version, records)?);
        let slot = 12 + 4 * usize::try_from(*index).ok()?;
        font.get_mut(slot..slot + 4)?.copy_from_slice(&start.to_be_bytes());
    }
    // A version 2 header names the signature of the whole collection after the faces.
    if font.get(4..6) == Some([0, 2].as_slice()) {
        let faces = usize::try_from(u32::from_be_bytes(font.get(8..12)?.try_into().ok()?)).ok()?;
        let signature = faces.checked_mul(4)?.checked_add(12)?;
        font.get_mut(signature..signature.checked_add(12)?)?.fill(0);
    }
    Some(font)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Issue, check};
    use crate::unnamed::tests::{collection, hack, weights};
    use crate::webfont::tests::woff;

    /// The names of face `index` of `font`, by ID.
    fn names(font: &[u8], index: u32) -> Vec<(u16, String)> {
        let (_, tables) = directory(&mut &*font, index).unwrap();
        let table = tables.iter().find(|table| table.tag == *b"name").and_then(|table| bytes_of(font, table));
        let names = Names::read(table);
        names.records.iter().map(|record| (record.id, record.text.clone().unwrap())).collect()
    }

    /// The first 8 digits of the id of face `index` of `font`, which made-up PostScript names have.
    fn digits(font: &[u8], index: u32) -> String {
        let id = plain_faces(font).iter().find(|face| face.index == index).unwrap().id;
        format!("{:08x}", id.0 >> 96)
    }

    #[test]
    fn a_web_font_s_plain_copy_gets_the_names_the_font_lacks_and_keeps_the_valid_ones() {
        type Named = &'static [(u16, &'static str)];
        let signed = || vec![(*b"DSIG", vec![0; 8])];
        let cases: [(&str, Vec<u8>, Named); 9] = [
            ("No table.woff", hack(None, &signed()), &[(1, "No table"), (2, "Regular"), (4, "No table"), (6, "Notable#-Regular")]),
            ("Junk.woff", hack(None, &[(*b"name", vec![0xFF; 40])]), &[(1, "Junk"), (2, "Regular"), (4, "Junk"), (6, "Junk#-Regular")]),
            ("\u{5B57}.woff", hack(Some(&[(2, "Bold")]), &[]), &[(1, "\u{5B57}"), (2, "Bold"), (4, "\u{5B57} Bold"), (6, "WebFont#-Bold")]),
            (
                "x.woff",
                hack(Some(&[(1, " "), (17, "Light")]), &[]),
                &[(1, "x Light"), (2, "Regular"), (4, "x Light"), (6, "x#-Light"), (16, "x"), (17, "Light")],
            ),
            ("x.woff", hack(Some(&[(6, "Good-Name")]), &[]), &[(1, "x"), (2, "Regular"), (4, "x"), (6, "Good-Name")]),
            ("x.woff", hack(Some(&[(1, "Real")]), &[]), &[(1, "Real"), (2, "Regular"), (4, "Real"), (6, "Real#-Regular")]),
            (
                "x.woff",
                hack(Some(&[(1, "Real"), (2, "Italic"), (4, "Its Own"), (5, "Version 2"), (6, "Not Valid")]), &[]),
                &[(1, "Real"), (2, "Italic"), (4, "Its Own"), (5, "Version 2"), (6, "Real#-Italic")],
            ),
            // The instance at weight 700 has no name, then one.
            ("v.woff", hack(None, &[(*b"fvar", weights())]), &[(1, "v"), (2, "Regular"), (4, "v"), (6, "v#-Regular"), (25, "v#"), (257, "wght 700")]),
            (
                "v.woff",
                hack(Some(&[(257, "Bold")]), &[(*b"fvar", weights())]),
                &[(1, "v"), (2, "Regular"), (4, "v"), (6, "v#-Regular"), (25, "v#"), (257, "Bold")],
            ),
        ];
        for (file, font, expected) in cases {
            let web = woff(&font);
            let copy = plain_copy(web.clone(), Path::new(file)).unwrap();
            let plain = unpack(web.clone()).unwrap();
            let expected: Vec<(u16, String)> = expected.iter().map(|(id, name)| (*id, name.replace('#', &digits(&plain, 0)))).collect();
            assert_eq!(names(&copy, 0), expected, "{file}");
            let found = check(&copy);
            assert!(!found.issues().iter().any(|issue| issue.in_names() || *issue == Issue::AdjustmentWrong), "{file}: {found:?}");
            assert!(!found.issues().contains(&Issue::ChecksumMismatch(*b"name")), "{file}: {found:?}");
            assert!(!found.is_damaged(), "{file}: {found:?}");
            let (_, tables) = directory(&mut copy.as_slice(), 0).unwrap();
            assert!(tables.iter().all(|table| table.tag != *b"DSIG"), "{file}: the old signature is gone");
            assert_eq!(plain_copy(web, Path::new(file)).unwrap(), copy, "{file}: the same bytes each time");
        }
    }

    #[test]
    fn a_web_font_with_good_names_and_any_plain_font_stay_as_they_are() {
        let named = hack(Some(&[(1, "Real"), (6, "Real-Regular")]), &[(*b"DSIG", vec![0; 8])]);
        for font in [epaint_default_fonts::HACK_REGULAR.to_vec(), named] {
            assert!(plain_copy(woff(&font), Path::new("x.woff")).unwrap() == unpack(woff(&font)).unwrap());
        }
        let unnamed = hack(None, &[]);
        assert!(plain_copy(unnamed.clone(), Path::new("x.ttf")).unwrap() == unnamed);
    }

    #[test]
    fn the_faces_of_a_collection_that_lack_names_get_them_and_the_others_stay() {
        let fonts = [hack(Some(&[(1, "Real"), (6, "Real-Regular")]), &[]), hack(None, &[]), hack(Some(&[(2, "Bold")]), &[]), hack(Some(&[]), &[])];
        let font = collection(&fonts);
        let named = named_tables(&font, Path::new("set.woff2")).unwrap();
        let copy = with_names_in_collection(font.clone(), &named).unwrap();
        assert_eq!(names(&copy, 0), names(&font, 0));
        for (index, family, style, prefix) in [(1, "set", "Regular", "set"), (2, "set", "Bold", "set"), (3, "set 4", "Regular", "set4")] {
            let names = names(&copy, index);
            for name in [(1, family.to_owned()), (2, style.to_owned()), (6, format!("{prefix}{}-{style}", digits(&font, index)))] {
                assert!(names.contains(&name), "{name:?} is not in {names:?}");
            }
        }
        assert!(!check(&copy).is_damaged(), "{:?}", check(&copy));
        assert_eq!(plain_faces(&copy).len(), 4);
    }

    /// The two instances have PostScript name IDs without a name, and styles without ASCII letters.
    #[test]
    fn instances_get_postscript_names_that_differ() {
        let mut fvar: Vec<u8> = [1u16, 0, 16, 2, 1, 20, 2, 10].into_iter().flat_map(u16::to_be_bytes).collect();
        fvar.extend_from_slice(b"wght");
        let axis_and_instances = [400u16, 0, 400, 0, 700, 0, 0, 256, 257, 0, 500, 0, 259, 258, 0, 700, 0, 260];
        fvar.extend(axis_and_instances.into_iter().flat_map(u16::to_be_bytes));
        let font = hack(Some(&[(257, "\u{7D30}"), (258, "\u{592A}")]), &[(*b"fvar", fvar)]);
        let names = names(&plain_copy(woff(&font), Path::new("v.woff")).unwrap(), 0);
        let postscript: HashSet<&str> = names.iter().filter(|(id, _)| [POSTSCRIPT, 259, 260].contains(id)).map(|(_, name)| name.as_str()).collect();
        assert_eq!(postscript.len(), 3, "{names:?}");
        assert!(postscript.iter().all(|name| is_postscript_name(name)), "{names:?}");
    }

    #[test]
    fn a_name_table_too_full_for_more_keeps_the_added_names() {
        // As many records as an offset to the strings can reach past.
        let own: Vec<(u16, &str)> = (0..5460).map(|i| (300 + i, "n")).collect();
        let copy = plain_copy(woff(&hack(Some(&own), &[])), Path::new("x.woff")).unwrap();
        assert!(names(&copy, 0).contains(&(1, "x".to_owned())));
        assert!(!check(&copy).is_damaged());
    }

    /// The font's own name comes after more records, or longer strings, than there is room for.
    #[test]
    fn a_name_table_too_full_for_more_keeps_the_names_the_font_is_registered_by() {
        // As many records, then as many bytes of strings, as an offset can reach past. The texts of the
        // long ones differ, since the same text is there once.
        let many = vec!["n".to_owned(); 5459];
        let long = (0..109).map(|i| format!("{i:0300}")).chain(["n".repeat(56)]).collect();
        for texts in [many, long] {
            let count = texts.len();
            let mut own: Vec<(u16, &str)> = (300..).zip(texts.iter().map(String::as_str)).collect();
            own.push((POSTSCRIPT, "Own-Name"));
            let copy = plain_copy(woff(&hack(Some(&own), &[])), Path::new("x.woff")).unwrap();
            let names = names(&copy, 0);
            assert!(names.contains(&(POSTSCRIPT, "Own-Name".to_owned())), "{count} names");
            assert!(names.contains(&(FAMILY, "x".to_owned())), "{count} names");
            assert!(!check(&copy).is_damaged(), "{count} names");
        }
    }

    /// A text that many names share is in the table once, so these fit, though their lengths add up to more.
    #[test]
    fn names_that_fit_since_they_share_a_text_stay_in_their_order() {
        let shared = "n".repeat(1000);
        let mut own: Vec<(u16, &str)> = (300..340).map(|id| (id, shared.as_str())).collect();
        own.push((POSTSCRIPT, "Own-Name"));
        let copy = plain_copy(woff(&hack(Some(&own), &[])), Path::new("x.woff")).unwrap();
        let (_, tables) = directory(&mut copy.as_slice(), 0).unwrap();
        let table = tables.iter().find(|table| table.tag == *b"name").and_then(|table| bytes_of(&copy, table)).unwrap();
        let name = Name::read(FontData::new(table)).unwrap();
        let at = |id: u16| name.name_record().iter().find(|record| record.name_id().to_u16() == id).unwrap().string_offset().to_u32();
        assert_eq!(names(&copy, 0).iter().filter(|(id, _)| *id >= 300).count(), 40);
        assert!(at(300) < at(POSTSCRIPT), "the font's own names stay in their order");
    }

    #[test]
    fn a_copy_takes_the_full_name_made_from_the_file_name_exactly_when_the_font_has_none_to_keep() {
        let dir = std::env::temp_dir().join(format!("craft-library-full-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.woff");
        for (own, taken) in [
            (&[(2, "Bold")][..], true),
            (&[(2, "Bold"), (4, "Its Own")], false),
            (&[(2, "Bold"), (4, " ")], true),
            // The style is no legacy one, so the name is the legacy family.
            (&[(4, "Its Own"), (17, "Light")], true),
        ] {
            let web = woff(&hack(Some(own), &[]));
            std::fs::write(&path, &web).unwrap();
            let face = plain_faces(&unpack(web.clone()).unwrap()).remove(0);
            assert_eq!(kept_full_name(&path, 0, &face.style).as_deref(), (!taken).then_some("Its Own"), "{own:?}");
            let made = full_name("x", &face.style);
            assert_eq!(names(&plain_copy(web, &path).unwrap(), 0).iter().any(|(_, name)| *name == made), taken, "{own:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
