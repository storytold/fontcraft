//! Graphics and page layout: SVG, PDF, the XMP font list of Illustrator files, IDML, and the
//! readers craft-libs has of the design apps' own formats.

use std::collections::{BTreeSet, HashSet};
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
/// The largest XMP packet read.
const MAX_XMP: usize = 16 << 20;

// ---- SVG

/// The first family of each `font-family` (SVG 2, 11.3; CSS Fonts 4, 2.1): the others stand in
/// for it. Some programs write a style's PostScript name there, so the name counts as both.
/// Fonts the file brings with `@font-face` are left out.
pub(crate) fn svg(bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    let mut names = BTreeSet::new();
    let mut own = HashSet::new();
    let mut sheets = String::new();
    elements(bytes, |_, attrs| {
        for (name, value) in attrs {
            match name.as_str() {
                "font-family" => names.extend(first_family(value)),
                "style" => names.extend(css_families(value)),
                _ => {}
            }
        }
    })?;
    let root = Options::local().parse(bytes).map_err(damaged)?;
    if root.local() != "svg" {
        return Err(Unread::Damaged("it is not an SVG drawing".to_owned()));
    }
    for style in root.descendants().filter(|el| el.local() == "style") {
        sheets.push_str(&style.text());
    }
    // Set the `@font-face` rules apart from the ones that use a font.
    let mut rest = sheets.as_str();
    while let Some(at) = rest.find("@font-face") {
        names.extend(css_families(&rest[..at]));
        let rule = &rest[at..];
        let end = rule.find('}').map_or(rule.len(), |end| end + 1);
        own.extend(css_families(&rule[..end]));
        rest = &rule[end..];
    }
    names.extend(css_families(rest));
    let needed = names.into_iter().filter(|name| !own.contains(name));
    Ok(needed.map(|name| NeededFont { family: Some(name.clone()), postscript: Some(name) }).collect())
}

/// The first family of each `font-family` declaration in `css`.
fn css_families(css: &str) -> Vec<String> {
    const PROPERTY: &str = "font-family";
    let mut found = Vec::new();
    // Lower-casing ASCII letters alone keeps every byte's place.
    let lower = css.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower.get(from..).and_then(|rest| rest.find(PROPERTY)) {
        from += at + PROPERTY.len();
        let Some(value) = css.get(from..).and_then(|rest| rest.trim_start().strip_prefix(':')) else { continue };
        let end = value.find([';', '}']).unwrap_or(value.len());
        found.extend(first_family(&value[..end]));
    }
    found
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
    let standard = ["Helvetica", "Times-", "Courier"].iter().any(|start| name.starts_with(start)) || matches!(name, "Symbol" | "ZapfDingbats");
    (!standard).then(|| name.to_owned())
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
