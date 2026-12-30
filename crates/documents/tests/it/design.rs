use craft::affinity::stream::Tag;
use craft::affinity::synth::{self as af, F, Method, tag};
use craft::cdr::synth::{self as cdr, V, list};
use craft::psd::builder::{LayerSpec, PixelData, PsdBuilder};
use craft::psd::descriptor::{Descriptor, Value};
use craft::psd::tagged::TaggedBlock;
use craft::psd::text::envelope::{TySh, write_tysh};
use craft_font_documents::{NeededFont, Unread};

use crate::{fonts, names, package};

pub const DRAWING: &str = r#"<svg xmlns="http://www.w3.org/2000/svg">
    <style>@font-face { font-family: "Own Face"; src: url(data:,) } .a { font-family: 'Sheet Face', serif }</style>
    <text font-family="Attribute Face, Other Face">a</text><text style="fill:red;font-family:Styled-Bold">b</text>
    <text font-family="sans-serif">c</text><text font-family="Own Face">d</text></svg>"#;

#[test]
fn a_drawing_needs_the_first_family_it_names_unless_it_brings_it() {
    assert_eq!(names("a.svg", DRAWING.as_bytes()), ["Attribute Face", "Sheet Face", "Styled-Bold"]);
}

#[test]
fn a_drawing_s_shorthand_names_a_font_after_the_size() {
    for (value, name) in
        [("16px 'Title Face', serif", "Title Face"), ("italic 700 1.5em/1.2 Title Face", "Title Face"), ("bold small / 1.2 Title-Bold", "Title-Bold")]
    {
        assert_eq!(names("a.svg", format!("<svg><text style=\"fill:red;font:{value}\">a</text></svg>").as_bytes()), [name], "{value}");
    }
}

#[test]
fn a_drawing_s_quoted_name_keeps_what_looks_like_a_comment() {
    let drawing = r#"<svg><text style="font-family: 'Title/*Alt*/Face' /* ' */; fill: red">a</text></svg>"#;
    assert_eq!(names("a.svg", drawing.as_bytes()), ["Title/*Alt*/Face"]);
}

#[test]
fn a_drawing_that_takes_a_font_from_the_system_needs_that_font() {
    let drawing = r#"<svg><style>@font-face { font-family: Alias; src: local("Title Face") }
        @font-face { font-family: Brought; src: local("Brought"), url(data:font/woff;base64,AAAA) }
        a { font-family: Alias } /* b { font-family: Remark } */ b { font-family: Brought }</style></svg>"#;
    assert_eq!(names("a.svg", drawing.as_bytes()), ["Title Face"]);
}

/// A PDF of the objects `objects`, numbered from 1; the first is the catalog.
fn pdf_of(objects: &[&str]) -> Vec<u8> {
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut places = Vec::new();
    for (at, object) in objects.iter().enumerate() {
        places.push(file.len());
        file.extend(format!("{} 0 obj\n{object}\nendobj\n", at + 1).bytes());
    }
    let table = file.len();
    file.extend(format!("xref\n0 {}\n0000000000 65535 f \n", places.len() + 1).bytes());
    for place in &places {
        file.extend(format!("{place:010} 00000 n \n").bytes());
    }
    file.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", places.len() + 1).bytes());
    file
}

pub fn pdf_file() -> Vec<u8> {
    pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>",
        "<< /Type /FontDescriptor /FontName /ABCDEF+Missing-Bold >>",
        "<< /Type /FontDescriptor /FontName /Inside-Regular /FontFile2 9 0 R >>",
        "<< /Type /FontDescriptor /FontName /Helvetica-Bold >>",
        "<< /Type /FontDescriptor /FontName /Plain#20Face,Italic >>",
        "<< /Type /FontDescriptor /FontName /HelveticaNeue >>",
    ])
}

#[test]
fn a_pdf_needs_the_fonts_it_leaves_out() {
    let found = fonts("a.pdf", &pdf_file()).unwrap();
    let family = NeededFont { family: Some("Plain Face".to_owned()), postscript: None };
    let style = NeededFont { family: None, postscript: Some("Missing-Bold".to_owned()) };
    let neue = NeededFont { family: None, postscript: Some("HelveticaNeue".to_owned()) };
    assert_eq!(found, [neue, style, family], "a name that only starts like a standard font's is another font");
}

pub fn illustrator_file(list: &str) -> Vec<u8> {
    let packet = format!(r#"<x:xmpmeta xmlns:x="x" xmlns:rdf="r" xmlns:t="t" xmlns:f="f"><rdf:RDF>{list}</rdf:RDF></x:xmpmeta>"#);
    [b"%PDF-1.5\n\xFF\xFE".as_slice(), packet.as_bytes(), b"\n%%EOF"].concat()
}

pub const FONT_LIST: &str = r#"<t:Fonts><rdf:Bag><rdf:li><f:fontName>Logo-Bold</f:fontName><f:fontFamily>Logo Face</f:fontFamily></rdf:li>
    <rdf:li><rdf:Description f:fontName="Text-Regular" f:fontFamily="Text Face"/></rdf:li></rdf:Bag></t:Fonts>"#;

#[test]
fn artwork_needs_the_fonts_its_metadata_lists() {
    let found = fonts("a.ai", &illustrator_file(FONT_LIST)).unwrap();
    let font = |family: &str, name: &str| NeededFont { family: Some(family.to_owned()), postscript: Some(name.to_owned()) };
    assert_eq!(found, [font("Logo Face", "Logo-Bold"), font("Text Face", "Text-Regular")]);
}

#[test]
fn artwork_without_a_font_list_does_not_count_as_needing_none() {
    assert_eq!(fonts("a.ai", &illustrator_file("")), Err(Unread::NotListed));
}

pub fn idml_file() -> Vec<u8> {
    let list = r#"<Fonts><FontFamily Name="Layout Face"><Font FontFamily="Layout Face" PostScriptName="Layout-Bold"/>
        <Font FontFamily="$ID/" PostScriptName="$ID/Composite"/></FontFamily></Fonts>"#;
    package(&[("designmap.xml", "<Document/>"), ("Resources/Fonts.xml", list)])
}

#[test]
fn a_layout_needs_the_fonts_of_its_resources() {
    let font = NeededFont { family: Some("Layout Face".to_owned()), postscript: Some("Layout-Bold".to_owned()) };
    assert_eq!(fonts("a.idml", &idml_file()), Ok(vec![font]));
}

pub fn photoshop_file() -> Vec<u8> {
    let mut text = Descriptor::default();
    let engine = craft::psd::engine_data::minimal("Text", "Title-Black", 24.0, [0.0; 3], 0);
    text.items.push((craft::psd::descriptor::Id::new("EngineData"), Value::RawData(engine)));
    let data = write_tysh(&TySh { transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], text, warp: None, bounds: [0.0; 4] }).unwrap();
    let mut layer = LayerSpec::new("Text", 0, 0, 1, 1, PixelData::Rgba8(vec![0; 4]));
    layer.extra_blocks.push(TaggedBlock::new(*b"TySh", data));
    let mut file = PsdBuilder::new(4, 4);
    file.push_layer(layer);
    file.to_bytes().unwrap()
}

#[test]
fn a_picture_needs_the_fonts_of_its_text_layers() {
    let font = NeededFont { family: None, postscript: Some("Title-Black".to_owned()) };
    assert_eq!(fonts("a.psd", &photoshop_file()), Ok(vec![font]));
}

fn object(class: &[u8; 4], fields: Vec<(Tag, F)>) -> F {
    F::Obj(tag(class), fields)
}

/// An Affinity document of one line of text: only the fields its text and font need.
pub fn affinity_file() -> Vec<u8> {
    // Members of an array of shared objects are defined, each with a number of its own.
    let shared = |id: u32, class: &[u8; 4], fields: Vec<(Tag, F)>| F::Shared(vec![F::Def(id, vec![tag(class)], fields)]);
    let font = object(b"Font", vec![(tag(b"Famy"), F::Str("Poster Face".into())), (tag(b"Post"), F::Str("Poster-Bold".into()))]);
    let look = object(b"GAtt", vec![(tag(b"DFnt"), font)]);
    let runs = F::Objs(tag(b"GlAR"), vec![vec![(tag(b"Indx"), F::I32(4)), (tag(b"Item"), look)]]);
    let line = vec![
        (tag(b"Glyp"), object(b"GStr", vec![(tag(b"Utf8"), F::Str("Text".into()))])),
        (tag(b"GAtt"), object(b"GlAS", vec![(tag(b"Runs"), runs)])),
    ];
    let frame = object(b"ArFr", vec![(tag(b"FrmB"), F::F64s(vec![10.0, 20.0, 210.0, 120.0])), (tag(b"ArtV"), F::F64(18.0))]);
    let text = vec![
        (tag(b"StSt"), object(b"Stry", vec![(tag(b"Blok"), shared(1, b"StBl", line))])),
        (tag(b"TxtH"), frame),
        (tag(b"Xfrm"), F::F64s(vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
    ];
    let spread = vec![(tag(b"SprB"), F::F64s(vec![0.0, 0.0, 400.0, 300.0])), (tag(b"Chld"), shared(2, b"TxtA", text))];
    let root = [
        (tag(b"UVCn"), object(b"UVCn", vec![(tag(b"UPPI"), F::F64(96.0))])),
        (tag(b"DocR"), object(b"DocN", vec![(tag(b"Chld"), shared(3, b"Sprd", spread))])),
    ];
    af::container(&[("doc.dat", &af::stream(&root), Method::Zlib)], None)
}

#[test]
fn an_affinity_document_needs_the_fonts_of_its_text() {
    let font = NeededFont { family: Some("Poster Face".to_owned()), postscript: Some("Poster-Bold".to_owned()) };
    for name in ["a.af", "a.afdesign", "a.afphoto", "a.afpub"] {
        assert_eq!(fonts(name, &affinity_file()), Ok(vec![font.clone()]), "{name}");
    }
}

/// A CorelDRAW drawing of one line of text in "Sign Face"; "Unused Face" is in its table alone.
pub fn corel_file(version: u16) -> Vec<u8> {
    let v = V(version);
    let style = cdr::TextStyle { id: 0x30, parent: 0, fill: 0x40, font: 0x10, align: 0x20 };
    let settings = list(
        b"doc ",
        vec![
            cdr::mcfg(v, 612.0, 792.0),
            list(b"fntt", vec![cdr::font_record(v, 2, 0, "Sign Face"), cdr::font_record(v, 5, 0, "Unused Face")]),
            cdr::stlt_text(v, &[(0x40, 1)], &[cdr::FontRow { id: 0x10, font: 2, charset: 0, size: 18.0, style: 0x40 }], &[(0x20, 2)], &[style]),
        ],
    );
    let text = cdr::TxText { frame: 9, artistic: true, on_path: false, frame_34: false, paras: vec![cdr::TxPara::plain(0x30, "Text")] };
    let object = cdr::text_object(v, 4, &[(200, 0x30_u32.to_le_bytes().to_vec())], None, &text);
    cdr::file_of(version, vec![settings, cdr::page(false, vec![cdr::layer(v, [0, 0, 0, 0x98], "Layer", vec![object])])])
}

#[test]
fn a_corel_drawing_needs_the_fonts_of_its_text() {
    assert_eq!(names("a.cdr", &corel_file(1100)), ["Sign Face"]);
}

/// An InDesign file down to its objects: the start of the file, twice, the table that places its
/// pages, a tree each of the objects, their classes and those without one, and a page of data.
pub fn indesign_file() -> Vec<u8> {
    const OBJECTS: u32 = 40;
    let page = |kind: u32, words: &[(usize, u32)]| {
        let mut page = vec![0; 4096];
        for (at, word) in words.iter().copied().chain([(0xFF4, kind)]) {
            page[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        page
    };
    // Entries of a tree: segment, object, length or class, page.
    let tree = |value: u32, step: u32| {
        let entry = |n: u32| [1, n + 1, value + step * n, 7].into_iter().enumerate().map(move |(at, word)| (4 + 16 * n as usize + 4 * at, word));
        page(6, &(0..OBJECTS).flat_map(entry).chain([(0, OBJECTS)]).collect::<Vec<_>>())
    };
    let mut file = Vec::new();
    for sequence in [2, 1] {
        let places = [(0x108, sequence), (0x118, 8), (0x3A8, 2), (0xB7C, 1), (0xB80, 2), (0xB84, 3), (0xB88, OBJECTS), (0xB90, OBJECTS)];
        let mut start = page(0, &places);
        start[..16].copy_from_slice(&indd::header::SIGNATURE);
        start[16..24].copy_from_slice(b"DOCUMENT");
        start[0x18] = 1;
        start[0x1D] = 20;
        file.extend(start);
    }
    file.extend(page(4, &[(0x80, 3)]));
    file.extend(page(5, &[(0x84, 4), (0x88, 5), (0x8C, 6)]));
    file.extend(tree(64, 32));
    file.extend(tree(1, 1));
    file.extend(page(6, &[]));
    file.extend(page(8, &(0..900).map(|n| (4 * n, (n % 9) as u32)).collect::<Vec<_>>()));
    file
}
