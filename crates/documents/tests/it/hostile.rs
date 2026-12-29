use craft_font_documents::{Unread, read};

use crate::{Folder, design, fonts, office, package};

/// Every kind of document, cut short and with bytes changed, ends in an answer. The reader's own
/// failure is an answer for the user, but a defect here.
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
        ("a.indd", craft::indd::SIGNATURE.to_vec()),
        ("a.psd", design::photoshop_file()),
        ("a.af", design::affinity_file()),
        ("a.cdr", design::corel_file(1100)),
    ];
    let folder = Folder::new();
    for (name, bytes) in documents {
        for step in 0..24 {
            let at = bytes.len() * step / 24;
            let mut changed = bytes.clone();
            changed[at..].iter_mut().step_by(97).for_each(|b| *b = !*b);
            for bytes in [&bytes[..at], &changed] {
                let answer = read(&folder.file(name, bytes));
                assert!(!matches!(&answer, Err(Unread::Damaged(why)) if why == "its reader failed"), "{name}, step {step}");
            }
        }
    }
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
