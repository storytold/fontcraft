use craft_font_documents::{Unread, read};

use crate::{Folder, design, fonts, office, package};

/// Every kind of document, cut short and with bytes changed, ends in an answer. The parts of a
/// package are damaged before they are packed, as damage to the packed bytes ends at their checksum.
#[test]
fn damaged_documents_end_in_an_answer() {
    let word = office::word_document();
    let documents = [
        ("a.docx", craft::docx::write(&word).unwrap()),
        ("a.doc", craft::doc_binary::write(&word).unwrap()),
        ("a.xlsx", office::sheet_file()),
        ("a.xls", office::old_sheet_file("Face")),
        ("a.pptx", office::slides_file()),
        ("a.ppt", office::old_slides_file(0x03E8, [0; 4])),
        ("a.odt", office::open_document_file()),
        ("a.svg", design::DRAWING.as_bytes().to_vec()),
        ("a.pdf", design::pdf_file()),
        ("a.ai", design::illustrator_file(design::FONT_LIST)),
        ("a.idml", design::idml_file()),
        ("a.indd", design::indesign_file()),
        ("a.psd", design::photoshop_file()),
        ("a.af", design::affinity_file()),
        ("a.cdr", design::corel_file(1100)),
    ];
    let folder = Folder::new();
    for (name, bytes) in documents {
        for step in 0..24 {
            let cut = |bytes: &[u8]| bytes[..bytes.len() * step / 24].to_vec();
            let change = |bytes: &[u8]| {
                let mut changed = bytes.to_vec();
                changed[bytes.len() * step / 24..].iter_mut().step_by(97).for_each(|b| *b = !*b);
                changed
            };
            for damage in [&cut as &dyn Fn(&[u8]) -> Vec<u8>, &change] {
                let _ = read(&folder.file(name, &damage(&bytes)));
                if bytes.starts_with(b"PK") {
                    let _ = read(&folder.file(name, &repacked(&bytes, damage)));
                }
            }
        }
    }
}

/// The package `bytes` with `damage` done to each of its parts in turn, all in one package.
fn repacked(bytes: &[u8], damage: &dyn Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let limits = craft::zip::Limits { max_entries: 100, max_total_bytes: 1 << 20 };
    let mut from = craft::zip::Archive::open(bytes, limits).unwrap();
    let names: Vec<String> = from.names().map(|name| name.into_owned()).collect();
    let mut to = craft::zip::Writer::new();
    for name in names {
        let part = from.read(&name, 1 << 20).unwrap().unwrap();
        // What names the other parts stays whole, or they would not be read at all.
        let part = if name.ends_with(".rels") || name.contains("Types") { part } else { damage(&part) };
        to.add(&name, &part, craft::zip::Compression::Deflated).unwrap();
    }
    to.finish().unwrap()
}

/// A name of 40 MB that each of 300,000 formats, 500 slides or 300,000 paragraphs refers to: copied
/// once for each, it would take terabytes.
#[test]
fn a_very_long_name_used_very_often_is_dropped_once() {
    let long = "x".repeat(40 << 20);
    let styles = format!(
        r#"<styleSheet><fonts><font><name val="{long}"/></font><font><name val="Cell Face"/></font></fonts><cellXfs>{}<xf fontId="1"/></cellXfs></styleSheet>"#,
        r#"<xf fontId="0"/>"#.repeat(300_000)
    );
    assert_eq!(crate::names("a.xlsx", &package(&[("xl/workbook.xml", "<workbook/>"), ("xl/styles.xml", &styles)])), ["Cell Face"]);

    let slides = office::slides_of_one_theme(500, &long);
    assert_eq!(crate::names("a.pptx", &slides), ["Theme Face"]);

    let content = format!(
        r#"<d><automatic-styles><style name="P" family="paragraph"><text-properties font-name="{long}" font-name-asian="Chinese Face"/></style></automatic-styles><body>{}</body></d>"#,
        r#"<p style-name="P">中</p>"#.repeat(300_000)
    );
    assert_eq!(crate::names("a.odt", &package(&[("content.xml", &content)])), ["Chinese Face"]);
}

/// Each space once counted as a style without a name, twice, and took 32 bytes for it: gigabytes
/// here.
#[test]
fn a_style_name_of_very_many_spaces_names_no_styles() {
    let content = format!(
        r#"<d><automatic-styles><style name="S" family="graphic"><text-properties font-name="Shape Face"/></style></automatic-styles><body>{}</body></d>"#,
        format!(r#"<rect style-name="{}S"/>"#, " ".repeat(20 << 20)).repeat(3)
    );
    assert_eq!(crate::names("a.odg", &package(&[("content.xml", &content)])), ["Shape Face"]);
}

#[test]
fn a_file_that_is_not_what_its_name_says_is_damaged_not_free_of_fonts() {
    for name in ["a.docx", "a.xlsx", "a.pptx", "a.odt", "a.doc", "a.xls", "a.ppt", "a.rtf", "a.svg", "a.pdf", "a.indd", "a.psd", "a.af", "a.cdr"] {
        assert!(matches!(fonts(name, b"plain text"), Err(Unread::Damaged(_) | Unread::NotListed)), "{name}");
    }
    let empty = package(&[("other.xml", "<a/>")]);
    for name in ["a.xlsx", "a.pptx", "a.odt", "a.idml"] {
        assert!(fonts(name, &empty).is_err(), "{name}");
    }
}

#[test]
fn only_a_file_of_a_known_kind_is_read() {
    let folder = Folder::new();
    assert_eq!(read(&folder.file("a.txt", b"text")), Err(Unread::NotSupported));
    assert!(matches!(read(&folder.0.join("missing.docx")), Err(Unread::Unreachable(_))));
    std::fs::create_dir(folder.0.join("folder.docx")).unwrap();
    assert_eq!(read(&folder.0.join("folder.docx")), Err(Unread::NotSupported));
}

/// A font's name goes into the window and the log, so one made to upset them is dropped.
#[test]
fn names_that_are_no_names_are_dropped() {
    let long = "x".repeat(5000);
    let drawing = format!("<svg><text font-family=\"Good Face\"/><text font-family=\"Bad&#10;Face\"/><text font-family=\"{long}\"/></svg>");
    assert_eq!(crate::names("a.svg", drawing.as_bytes()), ["Good Face"]);
}

/// Each name in the quoted text once read as a declaration of its own, holding the rest of the text.
#[test]
fn a_property_named_in_quotes_is_no_declaration() {
    let sheet = format!("a{{font-family:\"{}Inner\"}} b{{font-family:Good Face}}", "font-family:".repeat(4));
    assert_eq!(crate::names("a.svg", format!("<svg><style>{sheet}</style></svg>").as_bytes()).len(), 2);
}

#[test]
fn a_document_that_lists_too_many_fonts_is_not_read_in_part() {
    let many: String = (0..20_000).map(|n| format!("<text font-family=\"Face {n}\"/>")).collect();
    assert_eq!(fonts("a.svg", format!("<svg>{many}</svg>").as_bytes()), Err(Unread::TooLarge));
}

/// Looking at every source again for every name would take minutes here.
#[test]
fn a_font_face_rule_with_very_many_names_and_sources_ends() {
    let rule = "font-family:Own Face;src:format(x);".repeat(100_000);
    let drawing = format!("<svg><style>@font-face{{{rule}src:url(data:,)}} a{{font-family:Good Face}}</style></svg>");
    assert_eq!(crate::names("a.svg", drawing.as_bytes()), ["Good Face"]);
}
