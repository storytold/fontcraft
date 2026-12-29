//! Office documents: ECMA-376 (Office Open XML), OASIS OpenDocument 1.3, the binary formats of
//! Microsoft's Open Specifications and Rich Text Format.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;

use craft::wordmodel::walk::each_para;
use craft::wordmodel::{Blocks, Document, StyleSheet};
use craft::xml::{El, Event, Options};
use craft::zip::{SeekableArchive, SeekableLimits};
use craft::{cfb, doc_binary, docx, rtf as rich, xls, xml, zip};

use crate::read::{NeededFont, Unread, damaged};

/// The most bytes one part of a package unpacks to.
const MAX_PART: u64 = 64 << 20;
const PACKAGE: SeekableLimits = SeekableLimits { max_entries: 65_536, max_metadata_bytes: 32 << 20, max_total_bytes: 512 << 20 };
/// The most slides, layouts and masters read.
const MAX_SLIDE_PARTS: usize = 4_096;

pub(crate) type Package = SeekableArchive<File>;

/// The ZIP package in `file`. A protected Office document is a compound file instead.
pub(crate) fn package(mut file: File) -> Result<Package, Unread> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut head = Vec::new();
    file.by_ref().take(8).read_to_end(&mut head).map_err(|e| Unread::Unreachable(e.to_string()))?;
    if cfb::sniff(&head) {
        return Err(Unread::Protected);
    }
    file.seek(SeekFrom::Start(0)).map_err(|e| Unread::Unreachable(e.to_string()))?;
    SeekableArchive::open(file, PACKAGE).map_err(damaged)
}

/// The part `name`, `None` when the package has none.
pub(crate) fn part(package: &mut Package, name: &str) -> Result<Option<Vec<u8>>, Unread> {
    package.read(name, MAX_PART).map_err(|e: zip::Error| damaged(e))
}

/// Calls `each` with the local name and attributes of every element of `bytes`.
pub(crate) fn elements(bytes: &[u8], mut each: impl FnMut(&str, &[(String, String)])) -> Result<(), Unread> {
    let text = xml::to_utf8(bytes);
    let mut events = Options::local().events(&text);
    while let Some(event) = events.next().map_err(damaged)? {
        if let Event::Start { name, attrs } = event {
            each(&name, &attrs);
        }
    }
    Ok(())
}

pub(crate) fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(have, _)| have == name).map(|(_, value)| value.as_str())
}

/// The part names a pattern of `folder` and `extension` takes.
pub(crate) fn parts_in(package: &Package, folder: &str, extension: &str) -> Vec<String> {
    package.names().filter(|name| name.starts_with(folder) && name.ends_with(extension)).map(|name| name.into_owned()).collect()
}

// ---- Word processing

pub(crate) fn word(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    if docx::is_encrypted(bytes) {
        return Err(Unread::Protected);
    }
    docx::read(bytes).map(|document| document_fonts(&document)).map_err(damaged)
}

pub(crate) fn old_word(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    // Word also opens its newer format and rich text under this extension.
    if rich::is_rtf(bytes) {
        return rtf(bytes);
    }
    if bytes.starts_with(b"PK") {
        return word(bytes);
    }
    if doc_binary::is_encrypted(bytes) {
        return Err(Unread::Protected);
    }
    doc_binary::read(bytes).map(|document| document_fonts(&document)).map_err(damaged)
}

pub(crate) fn rtf(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    let document = rich::read(bytes).map_err(|_| Unread::Damaged("it is not rich text".to_owned()))?;
    let runs = document.paras().flat_map(|para| &para.runs).filter(|run| !run.text.trim().is_empty());
    let names: BTreeSet<&str> = runs.filter_map(|run| run.fmt.font.as_deref()).collect();
    Ok(names.into_iter().map(NeededFont::family).collect())
}

/// The fonts the text of `document` shows in, its headers, footers, notes and text boxes too: a
/// style or a font table entry nothing uses is left out.
fn document_fonts(document: &Document) -> Vec<NeededFont> {
    let mut names = BTreeSet::new();
    block_fonts(&document.styles, &document.body, &mut names);
    for part in document.parts.values() {
        block_fonts(&document.styles, &part.blocks, &mut names);
    }
    names.into_iter().map(NeededFont::family).collect()
}

fn block_fonts(styles: &StyleSheet, blocks: &Blocks, names: &mut BTreeSet<String>) {
    // Documents repeat a few formats over many runs; each is resolved once.
    let mut last = None;
    for block in blocks {
        each_para(block, 0, &mut |para| {
            let mut at = 0;
            for run in &para.runs {
                let end = at + run.len;
                let text = para.text.get(at..end).unwrap_or_default();
                at = end;
                if text.trim().is_empty() {
                    continue;
                }
                let style = para.props.style.as_deref();
                if last.as_ref().is_none_or(|(s, p, _)| *s != style || *p != &run.props) {
                    last = Some((style, &run.props, styles.resolve_char(style, &run.props)));
                }
                let Some((_, _, look)) = &last else { continue };
                for c in text.chars().filter(|c| !c.is_whitespace()) {
                    let font = if look.uses_complex(c) {
                        &look.font_cs
                    } else if is_east_asian(c) {
                        look.font_ea.as_ref().unwrap_or(&look.font)
                    } else {
                        &look.font
                    };
                    if !names.contains(font) {
                        names.insert(font.clone());
                    }
                }
            }
        });
    }
}

/// Whether Word sets `c` in the East Asian font of its run.
fn is_east_asian(c: char) -> bool {
    matches!(u32::from(c), 0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x2_0000..=0x3_FFFF)
}

// ---- Sheets

/// ECMA-376 Part 1, 18.8: the fonts the cell formats of the style sheet use, and those of rich
/// text in the shared strings and the drawings.
pub(crate) fn sheet(file: File) -> Result<Vec<NeededFont>, Unread> {
    let mut package = package(file)?;
    let mut names = BTreeSet::new();
    let styles = part(&mut package, "xl/styles.xml")?;
    if styles.is_none() && !package.contains("xl/workbook.xml") {
        return Err(Unread::Damaged("it holds no workbook".to_owned()));
    }
    if let Some(styles) = styles {
        let root = Options::local().parse(&styles).map_err(damaged)?;
        let fonts: Vec<Option<&str>> =
            root.child("fonts").map(|fonts| fonts.children("font").map(|font| font.child_attr("name", "val")).collect()).unwrap_or_default();
        for format in root.child("cellXfs").into_iter().flat_map(|formats| formats.children("xf")) {
            let font = format.attr_u32("fontId").unwrap_or(0) as usize;
            names.extend(fonts.get(font).copied().flatten().map(str::to_owned));
        }
    }
    if let Some(strings) = part(&mut package, "xl/sharedStrings.xml")? {
        elements(&strings, |name, attrs| {
            if name == "rFont" {
                names.extend(attr(attrs, "val").map(str::to_owned));
            }
        })?;
    }
    for drawing in parts_in(&package, "xl/drawings/drawing", ".xml") {
        if let Some(drawing) = part(&mut package, &drawing)? {
            typefaces(&drawing, &mut names)?;
        }
    }
    Ok(names.into_iter().map(NeededFont::family).collect())
}

pub(crate) fn old_sheet(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    if bytes.starts_with(b"PK") {
        return Err(Unread::NotListed);
    }
    if xls::is_encrypted(bytes) {
        return Err(Unread::Protected);
    }
    let book = xls::read(bytes).map_err(damaged)?.workbook;
    let names: BTreeSet<String> =
        book.normal_font.into_iter().chain(book.formats.into_iter().map(|format| format.font)).filter_map(|font| font.name).collect();
    Ok(names.into_iter().map(NeededFont::family).collect())
}

// ---- Slides

/// The typefaces DrawingML text in `bytes` names (ECMA-376 Part 1, 21.1.2.3); one that starts
/// with `+` stands for a font of the theme.
fn typefaces(bytes: &[u8], names: &mut BTreeSet<String>) -> Result<(), Unread> {
    elements(bytes, |name, attrs| {
        if matches!(name, "latin" | "ea" | "cs" | "sym" | "buFont") {
            names.extend(attr(attrs, "typeface").filter(|face| !face.is_empty() && !face.starts_with('+')).map(str::to_owned));
        }
    })
}

/// The parts `name` relates to with a relationship type that ends in one of `kinds` (ECMA-376
/// Part 2, 6.5), inside the package.
fn related(package: &mut Package, name: &str, kinds: &[&str]) -> Result<Vec<String>, Unread> {
    let (folder, file) = name.rsplit_once('/').unwrap_or(("", name));
    let Some(rels) = part(package, &format!("{folder}/_rels/{file}.rels"))? else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    elements(&rels, |element, attrs| {
        let kind = attr(attrs, "Type").and_then(|kind| kind.rsplit('/').next()).unwrap_or_default();
        if element == "Relationship"
            && kinds.contains(&kind)
            && attr(attrs, "TargetMode") != Some("External")
            && let Some(target) = attr(attrs, "Target")
        {
            found.push(joined(folder, target));
        }
    })?;
    Ok(found)
}

/// The part `target` names, seen from `folder`.
fn joined(folder: &str, target: &str) -> String {
    let mut path: Vec<&str> = if target.starts_with('/') { Vec::new() } else { folder.split('/').collect() };
    for step in target.split('/') {
        match step {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            step => path.push(step),
        }
    }
    path.join("/")
}

/// The fonts of the slides, and of the layouts, masters and themes they are made from. Layouts
/// no slide uses are left out.
pub(crate) fn slides(file: File) -> Result<Vec<NeededFont>, Unread> {
    let mut package = package(file)?;
    let mut todo = related(&mut package, "ppt/presentation.xml", &["slide"])?;
    if todo.is_empty() && !package.contains("ppt/presentation.xml") {
        return Err(Unread::Damaged("it holds no presentation".to_owned()));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut names = BTreeSet::new();
    while let Some(name) = todo.pop() {
        if seen.len() >= MAX_SLIDE_PARTS || !seen.insert(name.clone()) {
            continue;
        }
        let Some(bytes) = part(&mut package, &name)? else { continue };
        if name.contains("/theme/") {
            theme_fonts(&bytes, &mut names)?;
            continue;
        }
        typefaces(&bytes, &mut names)?;
        // A master names every layout made from it; only its theme matters here.
        let next: &[&str] = if name.contains("/slideMasters/") { &["theme"] } else { &["slideLayout", "slideMaster"] };
        todo.extend(related(&mut package, &name, next)?);
    }
    Ok(names.into_iter().map(NeededFont::family).collect())
}

/// The heading and body fonts of a theme (ECMA-376 Part 1, 20.1.4.1.18).
fn theme_fonts(bytes: &[u8], names: &mut BTreeSet<String>) -> Result<(), Unread> {
    let root = Options::local().parse(bytes).map_err(damaged)?;
    let Some(scheme) = root.path(&["themeElements", "fontScheme"]) else { return Ok(()) };
    for fonts in [scheme.child("majorFont"), scheme.child("minorFont")].into_iter().flatten() {
        let face = fonts.child_attr("latin", "typeface").filter(|face| !face.is_empty());
        names.extend(face.map(str::to_owned));
    }
    Ok(())
}

/// The font entities of a PowerPoint 97 to 2003 file ([MS-PPT] 2.9.8), found by walking the
/// records ([MS-PPT] 2.3.1) of its document stream.
pub(crate) fn old_slides(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    /// `recType` of a DocumentContainer, and of a FontEntityAtom.
    const DOCUMENT: u16 = 0x03E8;
    const FONT_ENTITY: u16 = 0x0FB7;
    /// `headerToken` of a CurrentUserAtom whose presentation is encrypted ([MS-PPT] 2.3.2).
    const ENCRYPTED: [u8; 4] = [0xDF, 0xC4, 0xD1, 0xF3];
    let file = cfb::CompoundFile::open(bytes).map_err(damaged)?;
    let cap = bytes.len() as u64;
    if file.read_path_capped("Current User", cap).is_ok_and(|user| user.get(12..16) == Some(&ENCRYPTED)) {
        return Err(Unread::Protected);
    }
    let stream = file.read_path_capped("PowerPoint Document", cap).map_err(damaged)?;
    let mut names = BTreeSet::new();
    let mut document = false;
    let mut at = 0_usize;
    while let Some(&[v0, v1, k0, k1, l0, l1, l2, l3]) = stream.get(at..at.saturating_add(8)) {
        let kind = u16::from_le_bytes([k0, k1]);
        let len = u32::from_le_bytes([l0, l1, l2, l3]) as usize;
        document |= kind == DOCUMENT;
        at += 8;
        // A container (`recVer` 0xF) holds records: the walk goes on inside it.
        if u16::from_le_bytes([v0, v1]) & 0xF == 0xF {
            continue;
        }
        let Some(data) = stream.get(at..at.saturating_add(len)) else { break };
        if kind == FONT_ENTITY {
            let units = data.as_chunks::<2>().0.iter().take(32).map(|pair| u16::from_le_bytes(*pair));
            names.insert(String::from_utf16_lossy(&units.take_while(|&unit| unit != 0).collect::<Vec<_>>()));
        }
        at += len;
    }
    // An older file has other records.
    if document { Ok(names.into_iter().map(NeededFont::family).collect()) } else { Err(Unread::NotListed) }
}

// ---- OpenDocument

/// The text properties of a style, and the style it is based on.
#[derive(Default)]
struct OdfStyle {
    parent: Option<String>,
    fonts: Vec<String>,
}

/// OASIS OpenDocument 1.3 Part 3: the fonts (16.29.7, 20.192) of the styles the content uses and
/// of those they are based on (19.514), through the font face declarations (16.23).
pub(crate) fn open_document(file: File) -> Result<Vec<NeededFont>, Unread> {
    let mut package = package(file)?;
    if let Some(manifest) = part(&mut package, "META-INF/manifest.xml")? {
        let mut protected = false;
        elements(&manifest, |name, _| protected |= name == "encryption-data")?;
        if protected {
            return Err(Unread::Protected);
        }
    }
    let content = part(&mut package, "content.xml")?.ok_or_else(|| Unread::Damaged("it holds no content".to_owned()))?;
    let styles = part(&mut package, "styles.xml")?;
    let mut faces: HashMap<String, String> = HashMap::new();
    let mut known: HashMap<String, OdfStyle> = HashMap::new();
    let mut used: Vec<String> = Vec::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    for bytes in styles.iter().chain([&content]) {
        let root = Options::local().parse(bytes).map_err(damaged)?;
        for face in root.child("font-face-decls").into_iter().flat_map(|decls| decls.children("font-face")) {
            if let (Some(name), Some(family)) = (face.attr("name"), face.attr("font-family")) {
                faces.insert(name.to_owned(), unquoted(family).to_owned());
            }
        }
        for group in ["styles", "automatic-styles", "master-styles"].iter().filter_map(|group| root.child(*group)) {
            for style in group.elements() {
                match (style.local(), style.attr("name")) {
                    ("default-style", _) => names.extend(odf_fonts(style)),
                    // The page headers and footers hold text of their own.
                    ("master-page", _) => used.extend(odf_uses(style)),
                    ("style", Some(name)) => {
                        let parent = style.attr("parent-style-name").map(str::to_owned);
                        known.insert(name.to_owned(), OdfStyle { parent, fonts: odf_fonts(style) });
                    }
                    _ => {}
                }
            }
        }
        used.extend(root.child("body").into_iter().flat_map(odf_uses));
    }
    let mut seen = HashSet::new();
    while let Some(name) = used.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if let Some(style) = known.get(&name) {
            names.extend(style.fonts.iter().cloned());
            used.extend(style.parent.clone());
        }
    }
    Ok(names.into_iter().map(|name| NeededFont::family(faces.get(&name).cloned().unwrap_or(name))).collect())
}

/// The names of the styles the elements in `el` have.
fn odf_uses(el: &El) -> Vec<String> {
    let names = el.descendants().filter(|el| el.local() != "style").flat_map(|el| {
        let styled = ["style-name", "text-style-name", "default-cell-style-name", "class-names"];
        styled.into_iter().filter_map(|name| el.attr(name)).flat_map(|names| names.split(' ')).map(str::to_owned).collect::<Vec<_>>()
    });
    let unique: HashSet<String> = names.collect();
    unique.into_iter().collect()
}

/// The Western font a style's text properties name: the declared face, else the family. The
/// fonts for Asian and complex text are named in every file, used or not, so they are left out.
fn odf_fonts(style: &El) -> Vec<String> {
    let named = |el: &El| el.attr("font-name").map(str::to_owned).or_else(|| el.attr("font-family").map(|family| unquoted(family).to_owned()));
    style.children("text-properties").filter_map(named).collect()
}

fn unquoted(family: &str) -> &str {
    family.trim().trim_matches(['\'', '"'])
}
