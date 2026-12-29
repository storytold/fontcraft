//! Graphics and page layout: SVG, PDF, the XMP font list of Illustrator files, IDML, and the
//! readers craft-libs has of the design apps' own formats.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::sync::Arc;

use craft::cdr::model::{Layer, Object};
use craft::pdf::syntax::object::{Dict, Name, Object as PdfObject};
use craft::psd::engine_data::{self, Value};
use craft::psd::source::{FileSource, Source};
use craft::xml::{El, Options};
use craft::{affinity as af, cdr, indd, pdf as portable, psd};

use crate::office::{Package, elements, package, part};
use crate::read::{NeededFont, Unread, damaged};

/// The most objects of a PDF looked at.
const MAX_OBJECTS: usize = 2_000_000;
/// The standard 14 fonts (9.6.2.2).
const STANDARD: [&str; 14] = [
    "Courier",
    "Courier-Bold",
    "Courier-BoldOblique",
    "Courier-Oblique",
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-BoldOblique",
    "Helvetica-Oblique",
    "Symbol",
    "Times-Bold",
    "Times-BoldItalic",
    "Times-Italic",
    "Times-Roman",
    "ZapfDingbats",
];
/// The largest XMP packet read.
const MAX_XMP: usize = 16 << 20;

// ---- SVG

/// The first family of each `font-family` or `font` (SVG 2, 11.3; CSS Fonts 4, 2.1 and 2.7): the
/// others stand in for it. Some programs write a style's PostScript name there, so the name counts
/// as both. Fonts the file brings with `@font-face` are left out.
pub(crate) fn svg(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    let mut names = BTreeSet::new();
    elements(bytes, |_, attrs| {
        for (name, value) in attrs {
            match name.as_str() {
                "font-family" => names.extend(first_family(value)),
                "style" => names.extend(rules(value).iter().flat_map(Rule::families)),
                _ => {}
            }
        }
    })?;
    let root = Options::local().parse(bytes).map_err(damaged)?;
    if root.local() != "svg" {
        return Err(Unread::Damaged("it is not an SVG drawing".to_owned()));
    }
    let mut sheets = String::new();
    for style in root.descendants().filter(|el| el.local() == "style") {
        sheets.push_str(&style.text());
        sheets.push('\n');
    }
    let mut own = HashSet::new();
    // The installed font behind the name a rule gives it.
    let mut local = HashMap::new();
    for rule in rules(&sheets) {
        if !rule.font_face {
            names.extend(rule.families());
            continue;
        }
        if rule.values("src").any(|source| source.to_ascii_lowercase().contains("url(")) {
            own.extend(rule.families());
        } else if let Some(name) = rule.values("src").find_map(local_name) {
            // As in a browser, the last declaration of a rule counts.
            local.extend(rule.families().pop().map(|family| (family, name)));
        }
    }
    let needed: BTreeSet<String> =
        names.into_iter().filter(|name| !own.contains(name)).map(|name| local.get(&name).cloned().unwrap_or(name)).collect();
    Ok(needed.into_iter().map(|name| NeededFont { family: Some(name.clone()), postscript: Some(name) }).collect())
}

/// The declarations of one CSS rule, or of a `style` attribute.
#[derive(Default)]
struct Rule {
    font_face: bool,
    /// Properties in small letters, and their values.
    declarations: Vec<(String, String)>,
}

impl Rule {
    fn add(&mut self, declaration: &str) {
        if let Some((property, value)) = declaration.split_once(':') {
            self.declarations.push((property.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }

    fn values<'a>(&'a self, property: &'a str) -> impl Iterator<Item = &'a str> {
        self.declarations.iter().filter(move |(have, _)| have == property).map(|(_, value)| value.as_str())
    }

    /// The first family of each declaration that sets one.
    fn families(&self) -> Vec<String> {
        let shorthand = self.values("font").filter_map(shorthand_families);
        self.values("font-family").chain(shorthand).filter_map(first_family).collect()
    }
}

/// The rules of `css` (CSS Syntax 3), read once from end to end. Text in quotes ends no
/// declaration, and a rule inside another counts on its own.
fn rules(css: &str) -> Vec<Rule> {
    let css = without_comments(css);
    let mut found = Vec::new();
    let mut rule = Rule::default();
    let (mut start, mut quote, mut escaped) = (0, None, false);
    for (at, c) in css.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        match (quote, c) {
            (_, '\\') => escaped = true,
            // A string without its end stops at the line's.
            (Some(open), c) if c == open || c == '\n' => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, ';' | '}') => {
                rule.add(&css[start..at]);
                if c == '}' {
                    found.push(std::mem::take(&mut rule));
                }
                start = at + 1;
            }
            (None, '{') => {
                let font_face = css[start..at].trim_end().to_ascii_lowercase().ends_with("@font-face");
                found.push(std::mem::replace(&mut rule, Rule { font_face, declarations: Vec::new() }));
                start = at + 1;
            }
            _ => {}
        }
    }
    rule.add(&css[start..]);
    found.push(rule);
    found
}

/// `css` without its comments; what looks like one inside quotes is text.
fn without_comments(css: &str) -> String {
    let mut kept = String::with_capacity(css.len());
    let mut chars = css.chars();
    let mut quote = None;
    while let Some(c) = chars.next() {
        if quote.is_none()
            && c == '/'
            && let Some(comment) = chars.as_str().strip_prefix('*')
        {
            chars = comment.split_once("*/").map_or("", |(_, after)| after).chars();
            continue;
        }
        kept.push(c);
        match (quote, c) {
            (_, '\\') => kept.extend(chars.next()),
            (Some(open), c) if c == open || c == '\n' => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            _ => {}
        }
    }
    kept
}

/// The family list of a `font` shorthand: what follows the size and the line height.
fn shorthand_families(value: &str) -> Option<&str> {
    const SIZES: [&str; 10] = ["xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large", "smaller", "larger"];
    let next = |text: &str| text.find(char::is_whitespace).unwrap_or(text.len());
    let mut rest = value;
    loop {
        rest = rest.trim_start();
        let (word, after) = rest.split_at(next(rest));
        let size = word.split('/').next()?;
        rest = after.trim_start();
        // A number alone is a weight.
        let number = size.starts_with(|c: char| c.is_ascii_digit() || c == '.') && size.parse::<f32>().is_err();
        if !number && !SIZES.contains(&size.to_ascii_lowercase().as_str()) {
            if rest.is_empty() {
                return None;
            }
            continue;
        }
        // The line height may stand apart from its slash.
        if word.ends_with('/') {
            rest = &rest[next(rest)..];
        } else if let Some(height) = rest.strip_prefix('/') {
            let height = height.trim_start();
            rest = &height[next(height)..];
        }
        return Some(rest);
    }
}

/// The first font a `src` takes from the system.
fn local_name(source: &str) -> Option<String> {
    let at = source.to_ascii_lowercase().find("local(")? + "local(".len();
    let name = source[at..].split(')').next()?.trim().trim_matches(['\'', '"']).trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn first_family(list: &str) -> Option<String> {
    let first = list.split(',').next()?.split('!').next()?.trim();
    let name = first.trim_matches(['\'', '"']).trim();
    let generic = ["serif", "sans-serif", "monospace", "cursive", "fantasy", "system-ui", "inherit", "initial", "unset", "math", "emoji"];
    (!name.is_empty() && !generic.contains(&name.to_ascii_lowercase().as_str()) && !name.starts_with("var(")).then(|| name.to_owned())
}

// ---- PDF

/// The fonts the file leaves out: a font descriptor (ISO 32000-2, 9.8) without a font program. A
/// font inside the file shows without being installed, and a viewer brings the standard 14.
pub(crate) fn pdf(bytes: Vec<u8>) -> Result<Vec<NeededFont>, Unread> {
    let file = portable::open(Arc::new(bytes), None).map_err(|e| match e {
        portable::OpenError::Load(portable::syntax::LoadPdfError::Decryption(_)) => Unread::Protected,
        e => damaged(e),
    })?;
    let mut names = BTreeSet::new();
    for object in file.objects().into_iter().take(MAX_OBJECTS) {
        let PdfObject::Dict(dict) = object else { continue };
        names.extend(missing_font(&dict));
    }
    Ok(names
        .into_iter()
        .map(|name| match name.split_once(',') {
            // "Family,Style" is how a TrueType font without a PostScript name is written (9.6.3).
            Some((family, _)) => NeededFont::family(family),
            None => NeededFont::postscript(name),
        })
        .collect())
}

fn missing_font(dict: &Dict<'_>) -> Option<String> {
    let of_type = dict.get::<Name<'_>>("Type").is_some_and(|kind| kind.as_str() == "FontDescriptor");
    if !of_type || ["FontFile", "FontFile2", "FontFile3"].iter().any(|key| dict.contains_key(key)) {
        return None;
    }
    let name = dict.get::<Name<'_>>("FontName")?;
    let name = name.as_str();
    // A subset's tag: six capitals and a plus sign (9.9.2).
    let name = match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => rest,
        _ => name,
    };
    (!STANDARD.contains(&name)).then(|| name.to_owned())
}

// ---- Illustrator

/// The fonts of the XMP Paged-Text schema (XMP Specification Part 2, 1.2.2.4 and 1.2.4): the
/// packet stands in the file as plain text.
pub(crate) fn illustrator(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    const START: &[u8] = b"<x:xmpmeta";
    const END: &[u8] = b"</x:xmpmeta>";
    let mut rest = bytes;
    while let Some(at) = find(rest, START) {
        rest = &rest[at..];
        let Some(end) = find(&rest[..rest.len().min(MAX_XMP)], END).map(|end| end + END.len()) else { break };
        if let Ok(packet) = Options::local().parse(&rest[..end])
            && let Some(fonts) = packet.descendants().find(|el| el.local() == "Fonts")
        {
            return Ok(fonts.descendants().filter(|el| el.local() == "li").map(xmp_font).collect());
        }
        rest = &rest[end..];
    }
    Err(Unread::NotListed)
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    let first = *what.first()?;
    let mut from = 0;
    loop {
        from += bytes.get(from..)?.iter().position(|&b| b == first)?;
        if bytes[from..].starts_with(what) {
            return Some(from);
        }
        from += 1;
    }
}

/// A Font value of XMP, whose fields are elements or attributes.
fn xmp_font(li: &El) -> NeededFont {
    let field =
        |name: &str| li.descendants().find_map(|el| if el.local() == name { Some(el.text().into_owned()) } else { el.attr(name).map(str::to_owned) });
    NeededFont { family: field("fontFamily"), postscript: field("fontName") }
}

// ---- InDesign

/// The fonts of an IDML package (IDML File Format Specification, `Resources/Fonts.xml`).
pub(crate) fn idml(file: File) -> Result<Vec<NeededFont>, Unread> {
    idml_fonts(&mut package(file)?)
}

fn idml_fonts(package: &mut Package) -> Result<Vec<NeededFont>, Unread> {
    let fonts = part(package, "Resources/Fonts.xml")?.ok_or(Unread::NotListed)?;
    font_resources(&fonts)
}

fn font_resources(xml: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    let mut found = Vec::new();
    elements(xml, |name, attrs| {
        if name == "Font" {
            let get = |key: &str| crate::office::attr(attrs, key).filter(|value| !value.starts_with("$ID/")).map(str::to_owned);
            found.push(NeededFont { family: get("FontFamily"), postscript: get("PostScriptName") });
        }
    })?;
    Ok(found)
}

pub(crate) fn indesign(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    if !indd::is_indd(bytes) {
        return Err(Unread::Damaged("it is not an InDesign document".to_owned()));
    }
    let converted = indd::convert(bytes, "document.indd").map_err(damaged)?;
    let limits = craft::zip::Limits { max_entries: 65_536, max_total_bytes: 256 << 20 };
    let mut package = craft::zip::Archive::open(&converted.idml, limits).map_err(damaged)?;
    let fonts = package.read("Resources/Fonts.xml", 64 << 20).map_err(damaged)?.ok_or(Unread::NotListed)?;
    font_resources(&fonts)
}

// ---- Photoshop

/// The PostScript names of the fonts the type layers' text runs use. A layer's font list also
/// names fonts no run uses, so the runs decide.
pub(crate) fn photoshop(file: File) -> Result<Vec<NeededFont>, Unread> {
    let source = FileSource::new(file).map_err(|e| Unread::Unreachable(e.to_string()))?;
    let file = psd::PsdFile::from_source(Source::new(source)).map_err(damaged)?;
    let mut names = BTreeSet::new();
    for layer in file.layers() {
        let Some(text) = layer.type_layer() else { continue };
        let Some(engine) = text.descriptor.get_raw_data("EngineData") else { continue };
        run_fonts(&engine_data::parse_lossy(engine), &mut names);
        names.extend(text.style.font);
    }
    Ok(names.into_iter().map(NeededFont::postscript).collect())
}

fn run_fonts(engine: &Value, names: &mut BTreeSet<String>) {
    let resources = engine.get("ResourceDict").or_else(|| engine.get("DocumentResources"));
    let Some(fonts) = resources.and_then(|resources| resources.get("FontSet")).and_then(Value::as_array) else { return };
    let runs = engine.path(&["EngineDict", "StyleRun", "RunArray"]).and_then(Value::as_array).unwrap_or_default();
    for run in runs {
        let font = run.path(&["StyleSheet", "StyleSheetData", "Font"]).and_then(Value::as_f64);
        // A negative or huge number finds no font: the cast saturates.
        let name = font.and_then(|at| fonts.get(at as usize)?.get("Name")?.as_str());
        names.extend(name.map(str::to_owned));
    }
}

// ---- Affinity

pub(crate) fn affinity(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    // No pixels: only the text matters.
    let limits = af::Limits { max_pixel_bytes: 0, ..af::Limits::default() };
    let document = af::read(bytes, limits).map_err(|e| match e {
        af::Error::Unsupported(_) => Unread::NotListed,
        af::Error::Limit(_) => Unread::TooLarge,
        e => damaged(e),
    })?;
    let mut fonts = BTreeSet::new();
    let mut todo: Vec<&af::model::Node> = document.spreads.iter().chain(&document.masters).flat_map(|spread| &spread.nodes).collect();
    while let Some(node) = todo.pop() {
        todo.extend(&node.children);
        let runs: Vec<&af::model::TextRun> = match &node.kind {
            af::model::Kind::Text(text) => text.runs.iter().collect(),
            af::model::Kind::Table(table) => table.cells.iter().flat_map(|cell| &cell.runs).collect(),
            _ => continue,
        };
        for run in runs.into_iter().filter(|run| !run.text.trim().is_empty()) {
            fonts.insert(NeededFont { family: Some(run.family.clone()), postscript: Some(run.postscript.clone()) });
        }
    }
    Ok(fonts.into_iter().collect())
}

// ---- CorelDRAW

pub(crate) fn corel(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    let limits = cdr::Limits { image_bytes: 0, bitmap_bytes: 0, ..cdr::Limits::default() };
    let drawing = cdr::read(bytes, limits).map_err(damaged)?;
    let layers: Vec<&Layer> = drawing.pages.iter().flat_map(|page| &page.layers).chain(&drawing.master).collect();
    let mut names = BTreeSet::new();
    let mut todo: Vec<&Object> = layers.into_iter().flat_map(|layer| &layer.objects).collect();
    while let Some(object) = todo.pop() {
        match object {
            Object::Group { objects, .. } | Object::Clip { objects, .. } => todo.extend(objects),
            Object::Text(text) => {
                let runs = text.paragraphs.iter().flat_map(|paragraph| &paragraph.runs).filter(|run| !run.text.trim().is_empty());
                names.extend(runs.filter_map(|run| run.font.as_ref()).map(|font| font.to_string()));
            }
            Object::Shape(_) | Object::Image(_) => {}
        }
    }
    // The text of versions before 7 and from 16 on isn't read, so its fonts are not known.
    if names.is_empty() && drawing.left_out.text > 0 {
        return Err(Unread::NotListed);
    }
    Ok(names.into_iter().map(NeededFont::family).collect())
}
