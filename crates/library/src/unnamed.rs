//! Fonts whose `name` table gives no family name, as web fonts often come: each is listed under
//! its file's name. The font catalog leaves such a face out, so the face is read from a stand-in,
//! a font in memory with the few tables the catalog reads and a family name added. The file itself
//! is only read.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;

use craft::font_catalog::{Catalog, FaceInfo, Limits, Source};

use crate::face::{FaceFlags, ScannedFace, fold};
use crate::id::{MAX_TABLE, ReadAt, Table, directory};

/// The family of a face without one until [`name_by_file`] names it: a private-use character. The
/// ids of a variable font's named instances are made from it, not from the file's name, so a
/// renamed file keeps them; another value would change those ids.
const UNNAMED: &str = "\u{E000}";

/// The most faces read from a collection, as in the catalog.
const MAX_FACES: u32 = 256;
/// The most bytes read from one file for its stand-ins.
const MAX_READ: usize = 64 << 20;
/// The tables with a face's outlines, in the catalog's order.
const OUTLINES: [&[u8; 4]; 4] = [b"glyf", b"CFF ", b"CFF2", b"VARC"];
/// A `name` table without names.
const NO_NAMES: &[u8] = &[0, 0, 0, 0, 0, 6];

/// `infos`, the faces the catalog read from `font`, and in file order with them the faces it left
/// out because they have no family name. A face without a family name in any language has the
/// family [`UNNAMED`].
pub(crate) fn with_unnamed(font: &mut impl ReadAt, mut infos: Vec<FaceInfo>) -> Vec<FaceInfo> {
    let mut font = Capped { font, left: MAX_READ };
    let listed: HashSet<u32> = infos.iter().map(|info| info.index).collect();
    for index in (0..face_count(&mut font)).filter(|index| !listed.contains(index)) {
        infos.extend(unnamed_faces(&mut font, index));
    }
    infos.sort_by_key(|info| info.index);

    // A name of only spaces is a name to the catalog. The font's other family names come first in
    // its place; the font's own face, which comes before its named instances, has them all.
    let mut family: Option<(u32, String)> = None;
    for info in infos.iter_mut().filter(|info| blank(&info.family)) {
        if family.as_ref().is_none_or(|(index, _)| *index != info.index) {
            let mut others = info.legacy_family.iter().chain(info.localized_families.iter().map(|other| &other.name));
            family = Some((info.index, others.find(|name| !blank(name)).map_or(UNNAMED, String::as_str).to_owned()));
        }
        if let Some((_, family)) = &family {
            info.family.clone_from(family);
            info.localized_families.retain(|other| !blank(&other.name) && other.name != *family);
        }
    }
    infos
}

/// Names the [`UNNAMED`] faces of the file at `path` after it: its name without the extension. A
/// font of a collection with a style that name already has there gets a number too: its own in the
/// file, or the next with which no other font there has its names.
pub(crate) fn name_by_file(faces: &mut [ScannedFace], path: &Path) {
    if faces.iter().all(|face| face.family != UNNAMED) {
        return;
    }
    let file = file_name(path);
    // The families and styles the file's fonts have.
    let named = faces.iter().filter(|face| face.family != UNNAMED);
    let mut taken: HashSet<(String, String)> = named.map(|face| (fold(&face.family), fold(&face.style))).collect();
    for font in faces.chunk_by_mut(|a, b| a.index == b.index) {
        if font.iter().any(|face| face.family != UNNAMED) {
            continue;
        }
        for face in font.iter_mut().filter(|face| blank(&face.style)) {
            face.style = "Regular".to_owned();
        }
        let styles: Vec<String> = font.iter().map(|face| fold(&face.style)).collect();
        let free = |family: &String| {
            let family = fold(family);
            !styles.iter().any(|style| taken.contains(&(family.clone(), style.clone())))
        };
        let number = font.first().map_or(0, |face| face.index) + 1;
        let mut names = std::iter::once(file.clone()).chain((number..).map(|number| format!("{file} {number}")));
        let family = names.find(free).unwrap_or_else(|| file.clone());
        taken.extend(styles.into_iter().map(|style| (fold(&family), style)));
        for face in font {
            // An instance without a PostScript name of its own is called by its family and style.
            if let Some(style) = face.postscript_name.as_deref().and_then(|name| name.strip_prefix(UNNAMED)) {
                face.postscript_name = Some(format!("{}{style}", family.replace(' ', "")));
                face.flags = face.flags.with(FaceFlags::FILE_POSTSCRIPT, true);
            }
            face.family.clone_from(&family);
        }
    }
}

/// Whether `face` has no family name of its own and isn't named yet ([`name_by_file`]).
pub(crate) fn is_unnamed(face: &ScannedFace) -> bool {
    face.family == UNNAMED
}

/// The name of the file at `path` without its extension, or with it when nothing else is there.
pub(crate) fn file_name(path: &Path) -> String {
    let text = |name: Option<&OsStr>| name.map(|name| name.to_string_lossy().into_owned()).filter(|name| !blank(name));
    text(path.file_stem()).or_else(|| text(path.file_name())).unwrap_or_default()
}

/// Whether `name` has nothing to read in it.
pub(crate) fn blank(name: &str) -> bool {
    name.chars().all(|c| c.is_whitespace() || c.is_control())
}

/// How many faces `font` says it holds, at most [`MAX_FACES`]; a single font is one.
pub(crate) fn face_count(font: &mut impl ReadAt) -> u32 {
    let Some(header) = font.read_at(0, 12) else { return 0 };
    if !header.starts_with(b"ttcf") {
        return 1;
    }
    header.get(8..12).and_then(|count| count.try_into().ok()).map_or(0, u32::from_be_bytes).min(MAX_FACES)
}

/// Face `index` of `font` and its named instances, when it is a readable font without a family
/// name. None when it has one: the catalog left it out for another reason.
fn unnamed_faces(font: &mut impl ReadAt, index: u32) -> Vec<FaceInfo> {
    let Some(font) = stand_in(font, index) else { return Vec::new() };
    // The catalog only reads the faces of the bytes here; it scans nothing.
    let mut infos = Catalog::of_files(Vec::new()).add_bytes(font, Source::User, &Limits::default()).unwrap_or_default();
    infos.retain(|info| info.family == UNNAMED);
    for info in &mut infos {
        info.index = index;
    }
    infos
}

/// A single font with the tables the catalog reads of face `index` of `font`, and [`UNNAMED`] as
/// the last of its family names. `None` when the face is not a readable font: a table every font
/// needs is missing or empty, or its outlines or its `name` table can't be read.
fn stand_in(font: &mut impl ReadAt, index: u32) -> Option<Vec<u8>> {
    let (version, tables) = directory(font, index)?;
    if ![[0, 1, 0, 0], *b"OTTO", *b"true"].contains(&version) {
        return None;
    }
    let find = |tag: &[u8; 4]| tables.iter().find(|table| table.tag == *tag);
    let filled = |table: &&Table| table.len > 0;
    find(b"head").filter(filled)?;
    find(b"maxp").filter(filled)?;
    // Only a `glyf` table can be empty: that of a font whose glyphs are all blank.
    let outlines = OUTLINES.into_iter().find_map(find).filter(|table| table.tag == *b"glyf" || filled(table))?;
    // The end of the outlines is in the file, so the file was not cut short before it.
    if let Some(last) = outlines.len.checked_sub(1) {
        font.read_at(u64::from(outlines.offset) + u64::from(last), 1)?;
    }
    let names = match find(b"name") {
        Some(table) => read(font, table)?,
        None => NO_NAMES.to_vec(),
    };
    // The catalog looks only at which outline table there is.
    let mut parts = vec![(outlines.tag, vec![0; 4]), (*b"name", with_family(&names).or_else(|| with_family(NO_NAMES))?)];
    for tag in [b"OS/2", b"fvar", b"post"] {
        parts.extend(find(tag).and_then(|table| read(font, table)).map(|data| (*tag, data)));
    }
    sfnt(version, parts)
}

/// The bytes of `table`; `None` when it is larger than [`MAX_TABLE`] or not all there.
fn read(font: &mut impl ReadAt, table: &Table) -> Option<Vec<u8>> {
    if table.len > MAX_TABLE { None } else { font.read_at(table.offset.into(), table.len as usize) }
}

/// The `name` table `table` with one more record at its end: [`UNNAMED`] as the family (ID 1), in
/// Japanese, since the catalog takes a name in another language only after every name in English
/// and every earlier record. A record that runs past the strings gets the length 0, since the
/// catalog reads it as empty and the new name's bytes would complete it. `None` when the table is
/// damaged.
fn with_family(table: &[u8]) -> Option<Vec<u8>> {
    let be16 = |at: usize| table.get(at..at + 2).and_then(|b| b.try_into().ok()).map(u16::from_be_bytes);
    let (version, count, storage) = (be16(0)?, be16(2)?, usize::from(be16(4)?));
    // After the records, a version 1 table has its language tags.
    let (records, tags) = table.get(6..storage)?.split_at_checked(12 * usize::from(count))?;
    // A record's offset has 16 bits: strings past what the new one can have are dropped.
    let strings = table.get(storage..)?;
    let strings = strings.get(..0xFFFE).unwrap_or(strings);
    let mut records = records.to_vec();
    for [.., len_high, len_low, at_high, at_low] in records.as_chunks_mut::<12>().0 {
        let len = usize::from(u16::from_be_bytes([*len_high, *len_low]));
        let at = usize::from(u16::from_be_bytes([*at_high, *at_low]));
        if at + len > strings.len() {
            (*len_high, *len_low) = (0, 0);
        }
    }
    let family: Vec<u8> = UNNAMED.encode_utf16().flat_map(u16::to_be_bytes).collect();

    let mut out = Vec::with_capacity(table.len() + 12 + family.len());
    for value in [version, count.checked_add(1)?, u16::try_from(storage + 12).ok()?] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(&records);
    for value in [3, 1, 0x0411, 1, u16::try_from(family.len()).ok()?, u16::try_from(strings.len()).ok()?] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(tags);
    out.extend_from_slice(strings);
    out.extend_from_slice(&family);
    Some(out)
}

/// A single font of `tables`, without checksums.
fn sfnt(version: [u8; 4], mut tables: Vec<([u8; 4], Vec<u8>)>) -> Option<Vec<u8>> {
    tables.sort_by_key(|(tag, _)| *tag);
    let mut font = version.to_vec();
    font.extend_from_slice(&u16::try_from(tables.len()).ok()?.to_be_bytes());
    font.extend_from_slice(&[0; 6]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        font.extend_from_slice(tag);
        for value in [0, u32::try_from(offset).ok()?, u32::try_from(data.len()).ok()?] {
            font.extend_from_slice(&value.to_be_bytes());
        }
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in &tables {
        font.extend_from_slice(data);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    Some(font)
}

/// Reads `font` until `left` bytes are read: a damaged collection can name the same large tables
/// for each of its faces.
struct Capped<'a, R> {
    font: &'a mut R,
    left: usize,
}

impl<R: ReadAt> ReadAt for Capped<'_, R> {
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        self.left = self.left.checked_sub(len)?;
        self.font.read_at(offset, len)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use epaint_default_fonts::HACK_REGULAR;

    use super::*;
    use crate::scan::{FileEntry, read_file};
    use crate::webfont::tests::woff;

    /// Hack with `names` (name ID and text) as its whole `name` table, or none, and `more` tables.
    pub(crate) fn hack(names: Option<&[(u16, &str)]>, more: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut font = HACK_REGULAR;
        let (version, tables) = directory(&mut font, 0).unwrap();
        let mut parts: Vec<([u8; 4], Vec<u8>)> =
            tables.iter().filter(|table| table.tag != *b"name").map(|table| (table.tag, read(&mut font, table).unwrap())).collect();
        parts.extend(names.map(|names| (*b"name", name_table(names))));
        parts.extend_from_slice(more);
        sfnt(version, parts).unwrap()
    }

    /// A `name` table with `names` in English for Windows.
    fn name_table(names: &[(u16, &str)]) -> Vec<u8> {
        let mut table: Vec<u8> = [0, names.len() as u16, 6 + 12 * names.len() as u16].into_iter().flat_map(u16::to_be_bytes).collect();
        let mut strings: Vec<u8> = Vec::new();
        for (id, text) in names {
            let text: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
            for value in [3, 1, 0x0409, *id, text.len() as u16, strings.len() as u16] {
                table.extend_from_slice(&value.to_be_bytes());
            }
            strings.extend(text);
        }
        table.extend(strings);
        table
    }

    /// An `fvar` table with a weight axis from 400 to 700 and an instance at 700 called by name 257.
    pub(crate) fn weights() -> Vec<u8> {
        let mut table: Vec<u8> = [1, 0, 16, 2, 1, 20, 1, 8].into_iter().flat_map(u16::to_be_bytes).collect();
        table.extend_from_slice(b"wght");
        table.extend([400u16, 0, 400, 0, 700, 0, 0, 256, 257, 0, 700, 0].into_iter().flat_map(u16::to_be_bytes));
        table
    }

    /// The collection of `fonts`.
    pub(crate) fn collection(fonts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"ttcf\0\x01\0\0".to_vec();
        out.extend_from_slice(&(fonts.len() as u32).to_be_bytes());
        let mut start = 12 + 4 * fonts.len();
        for font in fonts {
            out.extend_from_slice(&(start as u32).to_be_bytes());
            start += font.len();
        }
        for font in fonts {
            let start = out.len() as u32;
            let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
            out.extend_from_slice(font);
            for i in 0..tables {
                let at = start as usize + 12 + 16 * i + 8;
                let offset = u32::from_be_bytes(out[at..at + 4].try_into().unwrap()) + start;
                out[at..at + 4].copy_from_slice(&offset.to_be_bytes());
            }
        }
        out
    }

    fn read_as(name: &str, font: &[u8]) -> FileEntry {
        let dir = std::env::temp_dir().join(format!("craft-library-unnamed-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, font).unwrap();
        let entry = read_file(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        entry
    }

    #[test]
    fn a_font_without_a_family_name_is_listed_under_its_file_name() {
        let unnamed = hack(None, &[]);
        let cut = unnamed[..unnamed.len() / 4].to_vec();
        let mixed =
            collection(&[hack(Some(&[(1, "Real")]), &[]), unnamed.clone(), hack(Some(&[(5, "Version 2")]), &[]), hack(Some(&[(2, "Bold")]), &[])]);
        // The last character of the last name is past the end of the table.
        let cut_name = |names: &[(u16, &str)]| {
            let mut table = name_table(names);
            table.truncate(table.len() - 2);
            hack(None, &[(*b"name", table)])
        };
        // The font with its table `tag` empty.
        let without = |tag: &[u8; 4]| {
            let mut font = unnamed.clone();
            let records = 12..12 + 16 * usize::from(u16::from_be_bytes([font[4], font[5]]));
            let record = records.step_by(16).find(|&at| font[at..].starts_with(tag)).unwrap();
            font[record + 12..record + 16].fill(0);
            font
        };
        for (file, font, expected) in [
            ("No table.ttf", unnamed.clone(), &[("No table", "Regular")][..]),
            ("Größe 字.woff", woff(&unnamed), &[("Größe 字", "Regular")]),
            ("Empty.ttf", hack(Some(&[(16, ""), (1, ""), (2, "Bold")]), &[]), &[("Empty", "Bold")]),
            ("Spaces.woff", woff(&hack(Some(&[(16, " "), (1, "  "), (17, " ")]), &[])), &[("Spaces", "Regular")]),
            ("Spaces first.ttf", hack(Some(&[(16, " "), (1, "Legacy")]), &[]), &[("Legacy", "Regular")]),
            ("Only 1.ttf", hack(Some(&[(1, "Legacy")]), &[]), &[("Legacy", "Regular")]),
            ("Only 16.ttf", hack(Some(&[(16, "Typographic")]), &[]), &[("Typographic", "Regular")]),
            ("Mixed.ttc", mixed, &[("Real", "Regular"), ("Mixed", "Regular"), ("Mixed 3", "Regular"), ("Mixed", "Bold")]),
            ("Damaged names.ttf", hack(None, &[(*b"name", vec![0xFF; 40])]), &[("Damaged names", "Regular")]),
            ("Cut family.ttf", cut_name(&[(1, "Fam")]), &[("Cut family", "Regular")]),
            ("Cut style.ttf", cut_name(&[(2, "Bold")]), &[("Cut style", "Regular")]),
            ("Cut.ttf", cut, &[]),
            // A number is only for a style that is taken, and is one no other font there has.
            (
                "Set.ttc",
                collection(&[
                    hack(None, &[]),
                    hack(Some(&[(1, "Set 3")]), &[]),
                    hack(None, &[]),
                    hack(Some(&[(1, "Set"), (2, "Bold")]), &[]),
                    hack(Some(&[(2, "Bold")]), &[]),
                    hack(Some(&[(2, "Italic")]), &[]),
                ]),
                &[("Set", "Regular"), ("Set 3", "Regular"), ("Set 4", "Regular"), ("Set", "Bold"), ("Set 5", "Bold"), ("Set", "Italic")],
            ),
            ("No head.ttf", without(b"head"), &[]),
            ("No maxp.ttf", without(b"maxp"), &[]),
            ("Blank glyphs.ttf", without(b"glyf"), &[("Blank glyphs", "Regular")]),
            ("Junk.ttf", b"not a font at all".repeat(50), &[]),
        ] {
            let entry = read_as(file, &font);
            let faces: Vec<(&str, &str)> = entry.faces.iter().map(|face| (face.family.as_str(), face.style.as_str())).collect();
            assert_eq!(faces, expected, "{file}");
        }
    }

    #[test]
    fn a_renamed_file_without_a_family_name_keeps_the_ids_of_its_faces() {
        let font = hack(Some(&[(257, "Bold")]), &[(*b"fvar", weights())]);
        let (before, after) = (read_as("One Name.ttf", &font), read_as("Another.ttf", &font));
        let named = |entry: &FileEntry| -> Vec<(String, String, Option<String>)> {
            entry.faces.iter().map(|face| (face.family.clone(), face.style.clone(), face.postscript_name.clone())).collect()
        };
        let face = |family: &str, style: &str, postscript: Option<&str>| (family.to_owned(), style.to_owned(), postscript.map(str::to_owned));
        assert_eq!(named(&before), [face("One Name", "Regular", None), face("One Name", "Bold", Some("OneName-Bold"))]);
        assert_eq!(named(&after), [face("Another", "Regular", None), face("Another", "Bold", Some("Another-Bold"))]);
        let ids = |entry: &FileEntry| entry.faces.iter().map(|face| face.id).collect::<Vec<_>>();
        assert_eq!(ids(&before), ids(&after));
        assert_ne!(ids(&before)[0], ids(&before)[1]);
    }

    /// The instance's PostScript name is name 258, spelled as one made from the file's name would be.
    #[test]
    fn a_postscript_name_the_font_has_is_not_taken_for_one_made_from_the_file_name() {
        let mut fvar: Vec<u8> = [1u16, 0, 16, 2, 1, 20, 1, 10].into_iter().flat_map(u16::to_be_bytes).collect();
        fvar.extend_from_slice(b"wght");
        fvar.extend([400u16, 0, 400, 0, 700, 0, 0, 256, 257, 0, 700, 0, 258].into_iter().flat_map(u16::to_be_bytes));
        let font = hack(Some(&[(257, "Bold"), (258, "Own-Bold")]), &[(*b"fvar", fvar)]);
        let entry = read_as("Own.woff", &woff(&font));
        let instance = &entry.faces[1];
        assert_eq!((instance.family.as_str(), instance.postscript_name.as_deref()), ("Own", Some("Own-Bold")));
        assert!(!instance.postscript_from_file());

        let font = hack(Some(&[(257, "Bold")]), &[(*b"fvar", weights())]);
        assert!(read_as("Made.woff", &woff(&font)).faces[1].postscript_from_file());
    }
}
