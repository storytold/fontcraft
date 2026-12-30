//! Integrity checks of a font file: whether its tables are sound enough to hand to the operating
//! system. A damaged file is not activated; a warning only shows in the face's details.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use skrifa::raw::tables::name::Name;
use skrifa::raw::types::NameId;
use skrifa::raw::{FontData, FontRead, TableProvider};
use skrifa::{FontRef, MetadataProvider};

/// Collections are checked up to this many faces.
pub const MAX_FACES: usize = 64;
/// The most issues kept for one file.
const MAX_ISSUES: usize = 64;
/// A face with more tables than this is damaged; real fonts have a few dozen.
const MAX_TABLES: usize = 256;
/// Checksums are summed over at most this many times the file's length in total.
const CHECKSUM_BUDGET_FACTOR: usize = 4;
/// The most code points of one font's `cmap` that are examined.
const MAX_CMAP_MAPPINGS: usize = 0x11_0000;
const HEAD_MAGIC: u32 = 0x5F0F_3CF5;
const CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;
const UNITS_PER_EM: std::ops::RangeInclusive<u16> = 16..=16384;
const MAX_POSTSCRIPT_NAME: usize = 63;

/// The result of checking a font file: every face of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Check {
    /// Nothing found.
    Ok,
    /// The font works; these things are off.
    Warn(Vec<Issue>),
    /// The font would not load or draw reliably; it is not activated.
    Damaged(Vec<Issue>),
}

impl Check {
    /// Whether the file is too damaged to be activated.
    pub fn is_damaged(&self) -> bool {
        matches!(self, Check::Damaged(_))
    }

    /// The issues found, damage first.
    pub fn issues(&self) -> &[Issue] {
        match self {
            Check::Ok => &[],
            Check::Warn(issues) | Check::Damaged(issues) => issues,
        }
    }

    /// What this result, of the plain font a web font holds, says of the web font: damage that is
    /// only in its names is a warning. A web font is activated as a plain copy, which gets the names
    /// it lacks ([`crate::plain_copy`]); any other font is registered as it is.
    #[must_use]
    pub fn for_web_font(self) -> Check {
        match self {
            Check::Damaged(issues) if issues.iter().all(|issue| !issue.damaging() || issue.in_names()) => Check::Warn(issues),
            other => other,
        }
    }
}

/// One thing found wrong. Tags are table tags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Issue {
    /// Damaged: the file header or a table directory can't be read.
    Unreadable,
    /// Damaged: the table directory lists more tables than any real font has.
    TooManyTables,
    /// Damaged: a table lies partly or wholly outside the file.
    TableOutsideFile([u8; 4]),
    /// Damaged: two tables share bytes.
    TablesOverlap([u8; 4], [u8; 4]),
    /// Damaged: a required table is missing.
    MissingTable([u8; 4]),
    /// Damaged: no glyph data: `glyf` and `loca`, `CFF `, `CFF2`, `sbix`, `CBDT` and `CBLC`, or `EBDT` and `EBLC`.
    NoOutlines,
    /// Damaged: a table that its own parser refuses.
    UnreadableTable([u8; 4]),
    /// Damaged: `head` does not carry the magic number.
    BadMagic,
    /// Damaged: `unitsPerEm` is outside 16 to 16384.
    BadUnitsPerEm(u16),
    /// Damaged: `loca` has offsets that go down.
    LocaNotAscending,
    /// Damaged: `loca` has an offset past the end of `glyf`.
    LocaPastGlyf,
    /// Damaged: `maxp`, `hmtx` or `loca` disagree on how many glyphs there are.
    GlyphCountMismatch,
    /// Damaged: `cmap` maps a character to a glyph that does not exist.
    CmapGlyphOutOfRange,
    /// Damaged: no PostScript name.
    NoPostScriptName,
    /// Damaged: the PostScript name uses characters or a length the specification forbids.
    BadPostScriptName,
    /// Warning: a table's checksum is not the one in the directory.
    ChecksumMismatch([u8; 4]),
    /// Warning: `head.checkSumAdjustment` does not make the file's checksum right.
    AdjustmentWrong,
    /// Warning: `OS/2` or `post` is missing.
    MissingOptionalTable([u8; 4]),
    /// Warning: no family name for Windows.
    NoWindowsFamilyName,
    /// Warning: no version string.
    NoVersion,
}

impl Issue {
    fn damaging(&self) -> bool {
        !matches!(
            self,
            Issue::ChecksumMismatch(_) | Issue::AdjustmentWrong | Issue::MissingOptionalTable(_) | Issue::NoWindowsFamilyName | Issue::NoVersion
        )
    }

    /// Whether this is damage to the font's names: no `name` table that can be read, or no valid
    /// PostScript name.
    pub fn in_names(&self) -> bool {
        matches!(
            self,
            Issue::MissingTable([b'n', b'a', b'm', b'e'])
                | Issue::UnreadableTable([b'n', b'a', b'm', b'e'])
                | Issue::NoPostScriptName
                | Issue::BadPostScriptName
        )
    }

    /// Warnings, then damage to the names, then any other damage.
    fn severity(&self) -> u8 {
        u8::from(self.damaging()) + u8::from(self.damaging() && !self.in_names())
    }
}

/// Checks every face of the font file or collection `data`.
pub fn check(data: &[u8]) -> Check {
    let mut issues: Vec<Issue> = Vec::new();
    let starts = face_starts(data);
    let collection = data.starts_with(b"ttcf");
    let mut sums = Sums { cache: HashMap::new(), budget: data.len().saturating_mul(CHECKSUM_BUDGET_FACTOR) };
    match starts {
        None => issues.push(Issue::Unreadable),
        Some(starts) => {
            for (index, start) in starts.into_iter().enumerate().take(MAX_FACES) {
                for issue in check_face(data, index, start, collection, &mut sums) {
                    if issues.contains(&issue) {
                        continue;
                    }
                    if issues.len() < MAX_ISSUES {
                        issues.push(issue);
                    } else if let Some(last) = issues.last_mut()
                        && issue.severity() > last.severity()
                    {
                        // The worst kind of issue found is always among those kept.
                        *last = issue;
                    }
                }
            }
        }
    }
    if issues.is_empty() {
        Check::Ok
    } else if issues.iter().any(Issue::damaging) {
        issues.sort_by_key(|i| !i.damaging());
        Check::Damaged(issues)
    } else {
        Check::Warn(issues)
    }
}

fn be16(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at.checked_add(2)?).and_then(|b| b.try_into().ok()).map(u16::from_be_bytes)
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at.checked_add(4)?).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes)
}

/// Where each face's table directory starts; `None` when the header is not a font's.
fn face_starts(data: &[u8]) -> Option<Vec<usize>> {
    if data.starts_with(b"ttcf") {
        let count = usize::try_from(be32(data, 8)?).ok()?;
        if count == 0 {
            return None;
        }
        (0..count.min(MAX_FACES)).map(|i| usize::try_from(be32(data, 12usize.checked_add(i.checked_mul(4)?)?)?).ok()).collect()
    } else {
        let version = be32(data, 0)?;
        matches!(version, 0x0001_0000 | 0x4F54_544F | 0x7472_7565 | 0x7479_7031).then(|| vec![0])
    }
}

/// Table checksums already computed, and how many more bytes may be summed for this file.
struct Sums {
    cache: HashMap<(usize, usize, bool), u32>,
    budget: usize,
}

struct Table {
    tag: [u8; 4],
    checksum: u32,
    offset: usize,
    len: usize,
    inside: bool,
}

/// The checksum of a table.
pub(crate) fn word_sum(bytes: &[u8]) -> u32 {
    bytes.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

fn check_face(data: &[u8], index: usize, start: usize, collection: bool, sums: &mut Sums) -> Vec<Issue> {
    let mut issues = Vec::new();
    let Some(count) = be16(data, start.saturating_add(4)).map(usize::from) else { return vec![Issue::Unreadable] };
    if count > MAX_TABLES {
        return vec![Issue::TooManyTables];
    }
    let mut tables: Vec<Table> = Vec::with_capacity(count);
    for i in 0..count {
        let rec = start.saturating_add(12).saturating_add(16 * i);
        let (Some(tag), Some(checksum), Some(offset), Some(len)) =
            (data.get(rec..rec + 4), be32(data, rec + 4), be32(data, rec + 8), be32(data, rec + 12))
        else {
            return vec![Issue::Unreadable];
        };
        let (offset, len) = (offset as usize, len as usize);
        let inside = offset.checked_add(len).is_some_and(|end| end <= data.len());
        tables.push(Table { tag: [tag[0], tag[1], tag[2], tag[3]], checksum, offset, len, inside });
    }

    let mut ranges: Vec<(usize, usize, [u8; 4])> = Vec::new();
    for t in &tables {
        if !t.inside {
            issues.push(Issue::TableOutsideFile(t.tag));
        } else if t.len > 0 {
            ranges.push((t.offset, t.offset + t.len, t.tag));
        }
    }
    ranges.sort();
    for pair in ranges.windows(2) {
        if let [a, b] = pair
            && b.0 < a.1
        {
            issues.push(Issue::TablesOverlap(a.2, b.2));
        }
    }

    let bytes = |tag: &[u8; 4]| tables.iter().find(|t| &t.tag == tag && t.inside).and_then(|t| data.get(t.offset..t.offset + t.len));
    let present = |tag: &[u8; 4]| tables.iter().any(|t| &t.tag == tag);
    // A table that exists but lies outside the file is already reported.
    let unreadable = |tag: &[u8; 4]| present(tag) && bytes(tag).is_some();

    for tag in [b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name"] {
        if !present(tag) {
            issues.push(Issue::MissingTable(*tag));
        }
    }
    let truetype = present(b"glyf") && present(b"loca");
    let bitmaps = present(b"sbix") || (present(b"CBDT") && present(b"CBLC")) || (present(b"EBDT") && present(b"EBLC"));
    if !(truetype || bitmaps || present(b"CFF ") || present(b"CFF2")) {
        issues.push(Issue::NoOutlines);
    }
    for tag in [b"OS/2", b"post"] {
        if !present(tag) {
            issues.push(Issue::MissingOptionalTable(*tag));
        }
    }

    for t in tables.iter().filter(|t| t.inside) {
        let is_head = &t.tag == b"head";
        let key = (t.offset, t.len, is_head);
        let sum = match sums.cache.get(&key) {
            Some(sum) => *sum,
            None if t.len > sums.budget => continue,
            None => {
                sums.budget -= t.len;
                let Some(body) = data.get(t.offset..t.offset + t.len) else { continue };
                let sum = if is_head && body.len() >= 12 {
                    // The adjustment field counts as zero in the table's own checksum.
                    let mut copy = body.to_vec();
                    copy[8..12].fill(0);
                    word_sum(&copy)
                } else {
                    word_sum(body)
                };
                sums.cache.insert(key, sum);
                sum
            }
        };
        if sum != t.checksum {
            issues.push(Issue::ChecksumMismatch(t.tag));
        }
    }
    if !collection && bytes(b"head").is_some() && word_sum(data) != CHECKSUM_MAGIC {
        issues.push(Issue::AdjustmentWrong);
    }

    // The typed reads below fail on a table the bounds check already named.
    let font = FontRef::from_index(data, index as u32).ok();
    let mut num_glyphs: Option<u32> = None;

    if let Some(head) = bytes(b"head") {
        match FontData::new(head).read_at::<u32>(12) {
            Ok(magic) if magic != HEAD_MAGIC => issues.push(Issue::BadMagic),
            Ok(_) => {}
            Err(_) => issues.push(Issue::UnreadableTable(*b"head")),
        }
        match font.as_ref().and_then(|f| f.head().ok()) {
            Some(h) if !UNITS_PER_EM.contains(&h.units_per_em()) => issues.push(Issue::BadUnitsPerEm(h.units_per_em())),
            None if unreadable(b"head") && !issues.contains(&Issue::UnreadableTable(*b"head")) => issues.push(Issue::UnreadableTable(*b"head")),
            _ => {}
        }
    }
    if let Some(maxp) = bytes(b"maxp") {
        match be16(maxp, 4) {
            Some(n) if maxp.len() >= 6 => num_glyphs = Some(u32::from(n)),
            _ => issues.push(Issue::UnreadableTable(*b"maxp")),
        }
    }
    let hhea_count = bytes(b"hhea").and_then(|h| be16(h, 34)).map(u32::from);
    if bytes(b"hhea").is_some() && hhea_count.is_none() {
        issues.push(Issue::UnreadableTable(*b"hhea"));
    }
    if let (Some(n), Some(hm), Some(hmtx)) = (num_glyphs, hhea_count, bytes(b"hmtx")) {
        // Metrics for the glyphs after the first `hm` are two bytes each.
        let needed = (hm as usize).saturating_mul(4).saturating_add((n.saturating_sub(hm) as usize).saturating_mul(2));
        if hm == 0 || hm > n || hmtx.len() < needed {
            issues.push(Issue::GlyphCountMismatch);
        }
    }
    if truetype && let (Some(loca), Some(glyf)) = (bytes(b"loca"), bytes(b"glyf")) {
        let long = bytes(b"head").and_then(|h| be16(h, 50));
        match long {
            Some(0 | 1) => check_loca(loca, glyf.len(), long == Some(1), num_glyphs, &mut issues),
            _ => {
                if bytes(b"head").is_some() {
                    issues.push(Issue::UnreadableTable(*b"loca"));
                }
            }
        }
    }

    let name_bytes = bytes(b"name");
    if let Some(table) = name_bytes {
        match Name::read(FontData::new(table)) {
            Err(_) => issues.push(Issue::UnreadableTable(*b"name")),
            Ok(name) => check_names(&name, &mut issues),
        }
    }
    if let Some(font) = &font {
        if unreadable(b"cmap") {
            match font.cmap() {
                Err(_) => issues.push(Issue::UnreadableTable(*b"cmap")),
                Ok(_) => {
                    if let Some(n) = num_glyphs
                        && font.charmap().mappings().take(MAX_CMAP_MAPPINGS).any(|(_, gid)| gid.to_u32() >= n)
                    {
                        issues.push(Issue::CmapGlyphOutOfRange);
                    }
                }
            }
        }
        if unreadable(b"hmtx") && font.hmtx().is_err() {
            issues.push(Issue::UnreadableTable(*b"hmtx"));
        }
        if unreadable(b"CFF ") && font.cff().is_err() {
            issues.push(Issue::UnreadableTable(*b"CFF "));
        }
        if unreadable(b"CFF2") && font.cff2().is_err() {
            issues.push(Issue::UnreadableTable(*b"CFF2"));
        }
    }
    issues
}

/// `loca` has one more offset than the font has glyphs, ascending, none past the end of `glyf`.
/// Offsets beyond the count are padding and are not read.
fn check_loca(loca: &[u8], glyf_len: usize, long: bool, num_glyphs: Option<u32>, issues: &mut Vec<Issue>) {
    let width = if long { 4 } else { 2 };
    let entries = loca.len() / width;
    let Some(n) = num_glyphs else { return };
    if entries <= n as usize {
        issues.push(Issue::GlyphCountMismatch);
        return;
    }
    let mut previous = 0usize;
    let (mut descending, mut past) = (false, false);
    for i in 0..=n as usize {
        let at = i * width;
        let raw = if long { be32(loca, at).map(|v| v as usize) } else { be16(loca, at).map(|v| usize::from(v) * 2) };
        let Some(offset) = raw else { break };
        descending |= offset < previous;
        past |= offset > glyf_len;
        previous = offset;
    }
    if descending {
        issues.push(Issue::LocaNotAscending);
    }
    if past {
        issues.push(Issue::LocaPastGlyf);
    }
}

/// Whether a font can have the PostScript name `name`.
pub(crate) fn is_postscript_name(name: &str) -> bool {
    (1..=MAX_POSTSCRIPT_NAME).contains(&name.len()) && name.bytes().all(|b| (33..=126).contains(&b) && !b"[](){}<>/%".contains(&b))
}

/// Whether [`check`] finds damage in the names of a font with this `name` table.
pub(crate) fn names_damaged(table: Option<&[u8]>) -> bool {
    let Some(name) = table.and_then(|table| Name::read(FontData::new(table)).ok()) else { return true };
    let mut issues = Vec::new();
    check_names(&name, &mut issues);
    issues.iter().any(Issue::in_names)
}

fn check_names(name: &Name<'_>, issues: &mut Vec<Issue>) {
    let strings = |id: NameId| -> Vec<(u16, String)> {
        name.name_record()
            .iter()
            .filter(|r| r.name_id() == id)
            .filter_map(|r| Some((r.platform_id(), r.string(name.string_data()).ok()?.chars().collect::<String>())))
            .filter(|(_, s)| !s.trim().is_empty())
            .collect()
    };
    match strings(NameId::POSTSCRIPT_NAME).iter().min_by_key(|(platform, _)| match platform {
        3 => 0,
        1 => 1,
        _ => 2,
    }) {
        None => issues.push(Issue::NoPostScriptName),
        Some((_, ps)) => {
            if !is_postscript_name(ps) {
                issues.push(Issue::BadPostScriptName);
            }
        }
    }
    if !strings(NameId::FAMILY_NAME).iter().any(|(platform, _)| *platform == 3) {
        issues.push(Issue::NoWindowsFamilyName);
    }
    if strings(NameId::VERSION_STRING).is_empty() {
        issues.push(Issue::NoVersion);
    }
}

#[cfg(test)]
mod tests {
    use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

    use super::*;

    const FIXTURES: [(&[u8], &str); 2] = [(HACK_REGULAR, "Hack-Regular"), (UBUNTU_LIGHT, "Ubuntu-Light")];

    fn u32_at(b: &[u8], at: usize) -> usize {
        u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize
    }

    /// The directory record of `tag`, and the table's offset and length.
    fn table(font: &[u8], tag: &[u8; 4]) -> (usize, usize, usize) {
        let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
        let record = (0..count).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == tag).unwrap();
        (record, u32_at(font, record + 8), u32_at(font, record + 12))
    }

    fn put(font: &mut [u8], at: usize, bytes: &[u8]) {
        font[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn damaged(font: &[u8], issue: &Issue) {
        match check(font) {
            Check::Damaged(issues) => assert!(issues.contains(issue), "{issue:?} not in {issues:?}"),
            other => panic!("expected {issue:?}, got {other:?}"),
        }
    }

    #[test]
    fn many_table_records_are_damage() {
        let records = 5000usize;
        let len = 12 + 16 * records + 4096;
        let mut f = vec![0u8; len];
        f[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        f[4..6].copy_from_slice(&(records as u16).to_be_bytes());
        for i in 0..records {
            let r = 12 + 16 * i;
            f[r..r + 4].copy_from_slice(&(i as u32).to_be_bytes());
            f[r + 8..r + 12].copy_from_slice(&0u32.to_be_bytes());
            f[r + 12..r + 16].copy_from_slice(&((len - i) as u32).to_be_bytes());
        }
        damaged(&f, &Issue::TooManyTables);
    }

    #[test]
    fn checksum_work_is_bounded() {
        let (font, _) = FIXTURES[0];
        let mut f = font.to_vec();
        let count = usize::from(u16::from_be_bytes([f[4], f[5]]));
        // Every table claims a different length of the whole file, so no sum is shared.
        for i in 0..count {
            let r = 12 + 16 * i;
            put(&mut f, r + 8, &0u32.to_be_bytes());
            put(&mut f, r + 12, &((font.len() - i) as u32).to_be_bytes());
        }
        let mut sums = Sums { cache: HashMap::new(), budget: font.len() * CHECKSUM_BUDGET_FACTOR };
        let _ = check_face(&f, 0, 0, false, &mut sums);
        assert!(sums.budget <= font.len() * CHECKSUM_BUDGET_FACTOR);
        assert!(sums.cache.len() <= CHECKSUM_BUDGET_FACTOR);
    }

    #[test]
    fn sound_fonts_are_ok() {
        for (font, name) in FIXTURES {
            assert_eq!(check(font), Check::Ok, "{name}");
        }
    }

    #[test]
    fn broken_tables_are_damage() {
        for (font, ps_name) in FIXTURES {
            let (record, _, len) = table(font, b"glyf");
            let mut f = font.to_vec();
            put(&mut f, record + 12, &((len / 2) as u32).to_be_bytes());
            damaged(&f, &Issue::LocaPastGlyf);

            let (_, loca, loca_len) = table(font, b"loca");
            let mut f = font.to_vec();
            let (a, b) = (loca + loca_len / 2, loca + loca_len / 2 + 4);
            let (x, y) = (f[a..a + 4].to_vec(), f[b..b + 4].to_vec());
            assert_ne!(x, y);
            put(&mut f, a, &y);
            put(&mut f, b, &x);
            damaged(&f, &Issue::LocaNotAscending);

            let (_, maxp, _) = table(font, b"maxp");
            let mut f = font.to_vec();
            let glyphs = u16::from_be_bytes([f[maxp + 4], f[maxp + 5]]);
            put(&mut f, maxp + 4, &(glyphs + 100).to_be_bytes());
            damaged(&f, &Issue::GlyphCountMismatch);

            let (record, _, _) = table(font, b"cmap");
            let mut f = font.to_vec();
            put(&mut f, record, b"cmaq");
            damaged(&f, &Issue::MissingTable(*b"cmap"));

            let (record, _, _) = table(font, b"glyf");
            let mut f = font.to_vec();
            put(&mut f, record + 8, &(font.len() as u32).to_be_bytes());
            damaged(&f, &Issue::TableOutsideFile(*b"glyf"));

            // A space in the PostScript name, in both its Mac and Windows encodings.
            let (_, name, name_len) = table(font, b"name");
            let mut f = font.to_vec();
            let ascii = ps_name.as_bytes();
            let wide: Vec<u8> = ps_name.bytes().flat_map(|c| [0, c]).collect();
            let mut changed = 0;
            for (pattern, step) in [(ascii.to_vec(), 1), (wide, 2)] {
                for at in name..name + name_len - pattern.len() {
                    if f[at..at + pattern.len()] == pattern[..] {
                        f[at + 4 * step - 1] = b' ';
                        changed += 1;
                    }
                }
            }
            assert!(changed > 0);
            damaged(&f, &Issue::BadPostScriptName);
            assert_ne!(check(&f), check(font));

            assert!(check(&f[..f.len() / 2]).is_damaged());
        }
    }

    #[test]
    fn a_web_font_is_damaged_by_anything_but_its_names() {
        for (font, _) in FIXTURES {
            let mut unnamed = font.to_vec();
            let (name, _, _) = table(font, b"name");
            put(&mut unnamed, name, b"namf");
            damaged(&unnamed, &Issue::MissingTable(*b"name"));
            assert!(!check(&unnamed).for_web_font().is_damaged());

            let (_, head, _) = table(font, b"head");
            put(&mut unnamed, head + 12, &[0; 4]);
            assert!(check(&unnamed).for_web_font().is_damaged());
        }
    }

    #[test]
    fn other_damage_shows_beside_a_full_list_of_warnings() {
        // `hack` writes no checksums, so each table is a warning.
        let more: Vec<_> = (0..80u8).map(|i| ([b'x', b'x', b'0' + i / 10, b'0' + i % 10], vec![1; 4])).collect();
        let mut font = crate::unnamed::tests::hack(None, &more);
        let (_, head, _) = table(&font, b"head");
        put(&mut font, head + 12, &[0; 4]);
        assert_eq!(check(&font).issues().len(), MAX_ISSUES);
        assert!(check(&font).for_web_font().is_damaged());
    }

    #[test]
    fn bitmap_fonts_have_glyph_data() {
        for (font, _) in FIXTURES {
            let mut f = font.to_vec();
            let (glyf, _, _) = table(font, b"glyf");
            let (loca, _, _) = table(font, b"loca");
            put(&mut f, glyf, b"sbix");
            put(&mut f, loca, b"zzzz");
            assert!(!check(&f).issues().contains(&Issue::NoOutlines));
            put(&mut f, glyf, b"zzzy");
            assert!(check(&f).issues().contains(&Issue::NoOutlines));
        }
    }

    #[test]
    fn checksums_only_warn() {
        for (font, _) in FIXTURES {
            let (_, glyf, len) = table(font, b"glyf");
            let mut f = font.to_vec();
            f[glyf + len / 2] ^= 1;
            match check(&f) {
                Check::Warn(issues) => assert!(issues.contains(&Issue::ChecksumMismatch(*b"glyf")), "{issues:?}"),
                other => panic!("{other:?}"),
            }

            let (_, head, _) = table(font, b"head");
            let mut f = font.to_vec();
            f[head + 8] ^= 0x10;
            match check(&f) {
                Check::Warn(issues) => assert!(issues.contains(&Issue::AdjustmentWrong), "{issues:?}"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn hostile_input_does_not_panic() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        check(&[]);
        check(b"ttcf\0\x01\0\0\xff\xff\xff\xff");
        check(&[0xFF; 4096]);
        for (font, _) in FIXTURES {
            for len in (0..font.len()).step_by(font.len() / 97 + 1) {
                check(&font[..len]);
            }
            // Damage the header, directory and the start of the small tables.
            let limit = font.len().min(2048);
            for _ in 0..400 {
                let mut f = font.to_vec();
                for _ in 0..=next() % 6 {
                    let at = (next() as usize) % limit;
                    f[at] = next() as u8;
                }
                check(&f);
            }
            for _ in 0..200 {
                let mut f = font.to_vec();
                let at = (next() as usize) % f.len();
                f[at] = next() as u8;
                check(&f);
            }
        }
    }
}
