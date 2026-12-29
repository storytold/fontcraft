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
    package.read(name, MAX_PART).map_err(unread)
}

fn unread(e: zip::Error) -> Unread {
    if e.is_limit() { Unread::TooLarge } else { damaged(e) }
}

/// Whether the part `name`, which may be larger than those read whole, holds `word`, in UTF-8 or
/// UTF-16.
fn holds(package: &mut Package, name: &str, word: &[u8]) -> Result<bool, Unread> {
    use std::io::Read as _;
    let Some(mut reader) = package.open_entry(name, PACKAGE.max_total_bytes).map_err(unread)? else { return Ok(false) };
    let (mut read, mut text) = (vec![0; 64 << 10], Vec::<u8>::new());
    loop {
        let more = reader.read(&mut read).map_err(damaged)?;
        if more == 0 {
            return Ok(false);
        }
        // Without its zero bytes, UTF-16 has the letters of a tag side by side too.
        text.extend(read[..more].iter().filter(|&&byte| byte != 0));
        if text.windows(word.len()).any(|have| have == word) {
            return Ok(true);
        }
        // The word may go on in what is read next.
        text.drain(..text.len().saturating_sub(word.len() - 1));
    }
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
    let mut drawn = Drawn::default();
    for drawing in parts_in(&package, "xl/drawings/drawing", ".xml") {
        if let Some(drawing) = part(&mut package, &drawing)? {
            typefaces(&drawing, &mut drawn)?;
        }
    }
    names.append(&mut drawn.names);
    // Rich text may stand in the cells too (18.3.1.53), which few programs write: cells too large to
    // read whole matter only when they hold some.
    for name in parts_in(&package, "xl/worksheets/", ".xml") {
        let cells = match part(&mut package, &name) {
            Err(Unread::TooLarge) if !holds(&mut package, &name, b"rFont")? => continue,
            cells => cells?,
        };
        let Some(cells) = cells else { continue };
        elements(&cells, |name, attrs| {
            if name == "rFont" {
                names.extend(attr(attrs, "val").map(str::to_owned));
            }
        })?;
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

/// The scripts of a text that programs set in fonts of their own.
#[derive(Clone, Copy, Default)]
struct Scripts {
    asian: bool,
    complex: bool,
}

impl Scripts {
    fn add(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_ascii()) {
            self.asian |= is_east_asian(c);
            self.complex |= is_complex(c);
        }
    }

    fn join(&mut self, other: Scripts) {
        self.asian |= other.asian;
        self.complex |= other.complex;
    }
}

/// Whether `c` is of a script office apps set in the complex-script font: Hebrew, Arabic and the
/// scripts of India and South-East Asia.
fn is_complex(c: char) -> bool {
    matches!(u32::from(c), 0x0590..=0x109F | 0x1780..=0x17FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFE)
}

/// What the DrawingML text of some parts names.
#[derive(Default)]
struct Drawn {
    names: BTreeSet<String>,
    /// The fonts of the theme it refers to, such as `+mn-ea`.
    slots: BTreeSet<String>,
}

/// A slide, layout, master or theme.
#[derive(Default)]
struct SlidePart {
    slots: BTreeSet<String>,
    scripts: Scripts,
    /// The part it is made from.
    next: Option<String>,
    /// The fonts of a theme, by the names text refers to them by.
    theme: Vec<(String, String)>,
}

/// Adds the typefaces DrawingML text in `bytes` names (ECMA-376 Part 1, 21.1.2.3); one that
/// starts with `+` stands for a font of the theme. Returns the scripts of the text.
fn typefaces(bytes: &[u8], drawn: &mut Drawn) -> Result<Scripts, Unread> {
    let text = xml::to_utf8(bytes);
    let mut events = Options::local().events(&text);
    let mut scripts = Scripts::default();
    while let Some(event) = events.next().map_err(damaged)? {
        match event {
            Event::Start { name, attrs } if matches!(name.as_str(), "latin" | "ea" | "cs" | "sym" | "buFont") => {
                let Some(face) = attr(&attrs, "typeface").filter(|face| !face.is_empty()) else { continue };
                let place = if face.starts_with('+') { &mut drawn.slots } else { &mut drawn.names };
                place.insert(face.to_owned());
            }
            Event::Text(text) | Event::CData(text) => scripts.add(&text),
            _ => {}
        }
    }
    Ok(scripts)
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
    let shown = todo.clone();
    let mut read: HashMap<String, SlidePart> = HashMap::new();
    let mut names = BTreeSet::new();
    while let Some(name) = todo.pop() {
        if read.contains_key(&name) {
            continue;
        }
        if read.len() >= MAX_SLIDE_PARTS {
            return Err(Unread::TooLarge);
        }
        let mut found = SlidePart::default();
        if let Some(bytes) = part(&mut package, &name)? {
            if name.contains("/theme/") {
                found.theme = theme_fonts(&bytes)?;
            } else {
                let mut drawn = Drawn::default();
                found.scripts = typefaces(&bytes, &mut drawn)?;
                names.append(&mut drawn.names);
                found.slots = drawn.slots;
                // A master names every layout made from it; only its theme matters here.
                let next: &[&str] = if name.contains("/slideMasters/") { &["theme"] } else { &["slideLayout", "slideMaster"] };
                // A slide is made from one layout, that from one master, and that has one theme.
                found.next = related(&mut package, &name, next)?.into_iter().next();
                todo.extend(found.next.clone());
            }
        }
        read.insert(name, found);
    }
    for slide in shown.iter().filter_map(|name| read.get(name)) {
        // The slide, its layout, its master and the theme.
        let made_from: Vec<&SlidePart> = std::iter::successors(Some(slide), |part| read.get(part.next.as_ref()?)).take(4).collect();
        // Every master refers to the theme's fonts for Asian and complex text, so the slide's text
        // decides: that of layouts and masters is there to be replaced.
        let shows = |slot: &str| match slot.rsplit('-').next() {
            Some("ea") => slide.scripts.asian && made_from.iter().any(|part| part.slots.contains(slot)),
            Some("cs") => slide.scripts.complex && made_from.iter().any(|part| part.slots.contains(slot)),
            _ => true,
        };
        let faces = made_from.iter().flat_map(|part| &part.theme).filter(|(slot, _)| shows(slot));
        names.extend(faces.map(|(_, face)| face.clone()));
    }
    Ok(names.into_iter().map(NeededFont::family).collect())
}

/// The heading and body fonts of a theme (ECMA-376 Part 1, 20.1.4.1.18), each with the name text
/// refers to it by (20.1.10.81).
fn theme_fonts(bytes: &[u8]) -> Result<Vec<(String, String)>, Unread> {
    let root = Options::local().parse(bytes).map_err(damaged)?;
    let Some(scheme) = root.path(&["themeElements", "fontScheme"]) else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    for (group, short) in [("majorFont", "mj"), ("minorFont", "mn")] {
        let Some(fonts) = scheme.child(group) else { continue };
        for (element, script) in [("latin", "lt"), ("ea", "ea"), ("cs", "cs")] {
            let face = fonts.child_attr(element, "typeface").filter(|face| !face.is_empty());
            found.extend(face.map(|face| (format!("+{short}-{script}"), face.to_owned())));
        }
    }
    Ok(found)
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

/// The fonts OpenDocument text properties name for Western, Asian and complex text.
#[derive(Default)]
struct OdfFonts {
    western: BTreeSet<String>,
    asian: BTreeSet<String>,
    complex: BTreeSet<String>,
}

/// The family and the name of a style: styles of different families may share a name.
type StyleId<'a> = (&'a str, &'a str);

/// The text properties of a style, and the style it is based on.
struct OdfStyle<'a> {
    parent: Option<StyleId<'a>>,
    fonts: OdfFonts,
}

type OdfStyles<'a> = HashMap<StyleId<'a>, OdfStyle<'a>>;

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
    let mut defaults = Vec::new();
    let mut roots = Vec::new();
    for bytes in styles.iter().chain([&content]) {
        roots.push(Options::local().parse(bytes).map_err(damaged)?);
    }
    for root in &roots {
        for face in root.child("font-face-decls").into_iter().flat_map(|decls| decls.children("font-face")) {
            if let (Some(name), Some(family)) = (face.attr("name"), face.attr("font-family")) {
                faces.insert(name.to_owned(), unquoted(family).to_owned());
            }
        }
        defaults.extend(root.child("styles").into_iter().flat_map(|styles| styles.children("default-style")).map(odf_fonts));
    }
    let mut names: BTreeSet<String> = defaults.iter().flat_map(|fonts| &fonts.western).cloned().collect();
    for root in &roots {
        // Each part's automatic styles are its own; the others are for both.
        let mut known = OdfStyles::new();
        let common = roots.iter().flat_map(|root| root.child("styles"));
        for style in common.chain(root.child("automatic-styles")).flat_map(|group| group.children("style")) {
            if let (Some(family), Some(name)) = (style.attr("family"), style.attr("name")) {
                let parent = style.attr("parent-style-name").map(|parent| (family, parent));
                known.insert((family, name), OdfStyle { parent, fonts: odf_fonts(style) });
            }
        }
        // What holds text: the body, and the pages, whose headers and footers hold text of their own.
        let pages = root.child("master-styles").into_iter().flat_map(|styles| styles.children("master-page"));
        let texts: Vec<&El> = pages.chain(root.child("body")).collect();
        odf_names(&texts, &known, &defaults, &mut names);
    }
    Ok(names.into_iter().map(|name| NeededFont::family(faces.get(&name).cloned().unwrap_or(name))).collect())
}

/// Adds the fonts `texts` need to `names`.
fn odf_names(texts: &[&El], known: &OdfStyles<'_>, defaults: &[OdfFonts], names: &mut BTreeSet<String>) {
    let elements = || texts.iter().flat_map(|text| text.descendants());
    let columns: Vec<StyleId<'_>> = elements().filter_map(|el| el.attr(CELL_STYLE)).map(|name| ("table-cell", name)).collect();
    let mut todo: Vec<StyleId<'_>> = elements().flat_map(odf_styles).chain(columns.iter().copied()).collect();
    let mut seen = HashSet::new();
    while let Some(id) = todo.pop() {
        if let Some(style) = known.get(&id).filter(|_| seen.insert(id)) {
            names.extend(style.fonts.western.iter().cloned());
            todo.extend(style.parent);
        }
    }
    // Files name fonts for Asian and complex text whether or not they hold any, so the text decides.
    let (asian, complex) = (suppliers(known, |fonts| &fonts.asian), suppliers(known, |fonts| &fonts.complex));
    let mut open = Scripts::default();
    for text in texts {
        open.join(odf_text(text, &asian, &complex, names));
    }
    // Text that has its font from no style around it has it from its column's, which stands
    // elsewhere, or from a default style.
    if open.asian {
        names.extend(columns.iter().filter_map(|id| *asian.get(id)?).chain(defaults.iter().map(|fonts| &fonts.asian)).flatten().cloned());
    }
    if open.complex {
        names.extend(columns.iter().filter_map(|id| *complex.get(id)?).chain(defaults.iter().map(|fonts| &fonts.complex)).flatten().cloned());
    }
}

/// The attribute of a table's column that names the style of its cells.
const CELL_STYLE: &str = "default-cell-style-name";

/// The styles `el` has: which family an attribute means depends on the element.
fn odf_styles(el: &El) -> Vec<StyleId<'_>> {
    let families: &[&str] = match el.local() {
        "p" | "h" => &["paragraph"],
        "span" | "a" | "ruby-text" => &["text"],
        "table-cell" | "covered-table-cell" => &["table-cell"],
        // These set no text.
        "table" | "table-row" | "table-column" | "section" | "list" | "page" => &[],
        // Shapes: drawings and presentations have a family each.
        _ => &["graphic", "presentation"],
    };
    let own = ["style-name", "class-names"].into_iter().filter_map(|name| el.attr(name)).flat_map(|names| names.split(' '));
    let own = own.flat_map(|name| families.iter().map(move |family| (*family, name)));
    own.chain(el.attr("text-style-name").map(|name| ("paragraph", name))).collect()
}

/// The fonts each style supplies for one kind of text: its own, else those of the nearest style it
/// is based on that names some.
type Suppliers<'a> = HashMap<StyleId<'a>, Option<&'a BTreeSet<String>>>;

fn suppliers<'a>(known: &'a OdfStyles<'a>, of: fn(&OdfFonts) -> &BTreeSet<String>) -> Suppliers<'a> {
    let mut found = Suppliers::new();
    for id in known.keys() {
        let mut based = Vec::new();
        let mut next = Some(*id);
        let fonts = loop {
            let Some((id, style)) = next.and_then(|id| Some((id, known.get(&id)?))) else { break None };
            if let Some(fonts) = found.get(&id) {
                break *fonts;
            }
            // A style based on itself in the end supplies nothing.
            found.insert(id, None);
            based.push(id);
            let fonts = of(&style.fonts);
            if !fonts.is_empty() {
                break Some(fonts);
            }
            next = style.parent;
        };
        found.extend(based.into_iter().map(|id| (id, fonts)));
    }
    found
}

/// Adds the fonts the Asian and complex text in `el` has from the nearest style around it to
/// `names`, and returns the scripts of the text no style in `el` has a font for. The reader limits
/// how deep elements nest.
fn odf_text(el: &El, asian: &Suppliers<'_>, complex: &Suppliers<'_>, names: &mut BTreeSet<String>) -> Scripts {
    let mut open = Scripts::default();
    open.add(&el.text());
    for inner in el.elements() {
        open.join(odf_text(inner, asian, complex, names));
    }
    for (open, suppliers) in [(&mut open.asian, asian), (&mut open.complex, complex)] {
        if *open {
            for fonts in odf_styles(el).into_iter().filter_map(|id| *suppliers.get(&id)?) {
                names.extend(fonts.iter().cloned());
                *open = false;
            }
        }
    }
    open
}

/// The fonts a style's text properties name for each kind of script: the declared face, else the
/// family.
fn odf_fonts(style: &El) -> OdfFonts {
    let named = |name: &str, family: &str| {
        let of = |el: &El| el.attr(name).map(str::to_owned).or_else(|| el.attr(family).map(|family| unquoted(family).to_owned()));
        style.children("text-properties").filter_map(of).collect()
    };
    OdfFonts {
        western: named("font-name", "font-family"),
        asian: named("font-name-asian", "font-family-asian"),
        complex: named("font-name-complex", "font-family-complex"),
    }
}

fn unquoted(family: &str) -> &str {
    family.trim().trim_matches(['\'', '"'])
}
