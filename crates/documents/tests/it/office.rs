use std::sync::Arc;

use craft::wordmodel::{CharProps, Document, Paragraph, para_block};
use craft_font_documents::Unread;

use crate::{compound, fonts, names, package};

/// Text in "Body Face" and, in Hebrew and Chinese, in the fonts for those; a style nothing uses
/// names "Unused Face".
pub fn word_document() -> Document {
    let mut document = Document::new();
    let props = CharProps {
        font: Some("Body Face".to_owned()),
        font_ea: Some("Chinese Face".to_owned()),
        font_cs: Some("Hebrew Face".to_owned()),
        ..CharProps::default()
    };
    document.body = vec![para_block(Paragraph::with_text("Text", props))];
    let styles = Arc::make_mut(&mut document.styles);
    if let Some(style) = styles.styles.last_mut() {
        style.chr.font = Some("Unused Face".to_owned());
    }
    document
}

#[test]
fn a_word_document_needs_the_fonts_its_text_shows_in() {
    let mut document = word_document();
    assert_eq!(names("a.docx", &craft::docx::write(&document).unwrap()), ["Body Face"]);
    let props = CharProps { font: Some("Body Face".to_owned()), font_ea: Some("Chinese Face".to_owned()), ..CharProps::default() };
    document.body.push(para_block(Paragraph::with_text("中文", props)));
    assert_eq!(names("a.docx", &craft::docx::write(&document).unwrap()), ["Body Face", "Chinese Face"]);
}

#[test]
fn an_old_word_document_is_read_whichever_format_it_holds() {
    let document = word_document();
    assert_eq!(names("a.doc", &craft::doc_binary::write(&document).unwrap()), ["Body Face"]);
    assert_eq!(names("b.doc", &craft::docx::write(&document).unwrap()), ["Body Face"]);
    assert_eq!(names("c.doc", RICH_TEXT.as_bytes()), ["Body Face"]);
}

const RICH_TEXT: &str = r"{\rtf1\ansi\deff0{\fonttbl{\f0 Body Face;}{\f1 Unused Face;}}\f0 Text\par}";

#[test]
fn rich_text_needs_the_fonts_of_its_text_not_of_its_table() {
    assert_eq!(names("a.rtf", RICH_TEXT.as_bytes()), ["Body Face"]);
}

pub fn sheet_file() -> Vec<u8> {
    package(&[
        ("xl/workbook.xml", "<workbook/>"),
        (
            "xl/styles.xml",
            r#"<styleSheet><fonts><font><name val="Cell Face"/></font><font><name val="Unused Face"/></font></fonts>
               <cellXfs><xf fontId="0"/></cellXfs></styleSheet>"#,
        ),
        ("xl/sharedStrings.xml", r#"<sst><si><r><rPr><rFont val="Rich Face"/></rPr><t>a</t></r></si></sst>"#),
        ("xl/worksheets/sheet1.xml", r#"<worksheet><c t="inlineStr"><is><r><rPr><rFont val="Inline Face"/></rPr><t>a</t></r></is></c></worksheet>"#),
        ("xl/drawings/drawing1.xml", r#"<wsDr xmlns:a="a"><a:latin typeface="Box Face"/><a:latin typeface="+mn-lt"/></wsDr>"#),
    ])
}

#[test]
fn a_sheet_needs_the_fonts_its_cells_and_boxes_use() {
    assert_eq!(names("a.xlsx", &sheet_file()), ["Box Face", "Cell Face", "Inline Face", "Rich Face"]);
}

/// A sheet too large to read whole ends the reading only when rich text in it names a font.
#[test]
fn a_very_large_sheet_is_read_unless_its_cells_name_fonts() {
    let sheet = |cell: &str| {
        let cells = format!("<worksheet>{}{cell}</worksheet>", " ".repeat(65 << 20));
        let format = r#"<styleSheet><fonts><font><name val="Cell Face"/></font></fonts><cellXfs><xf fontId="0"/></cellXfs></styleSheet>"#;
        fonts("a.xlsx", &package(&[("xl/workbook.xml", "<workbook/>"), ("xl/styles.xml", format), ("xl/worksheets/sheet1.xml", &cells)]))
    };
    assert_eq!(sheet("<c/>").map(|fonts| fonts.len()), Ok(1));
    let rich = r#"<rFont val="Inline Face"/>"#;
    assert_eq!(sheet(rich), Err(Unread::TooLarge));
    // The same tag as UTF-16 has it.
    assert_eq!(sheet(&rich.chars().flat_map(|c| [c, '\0']).collect::<String>()), Err(Unread::TooLarge));
}

/// A workbook of one cell whose font table holds `font`: the record goes in after the first one,
/// and the sheet's place in the stream moves by its length.
pub fn old_sheet_file(font: &str) -> Vec<u8> {
    let made = craft::xls::testing::workbook(&[("Sheet", vec![vec!["text".to_owned()]])]).unwrap();
    let file = craft::cfb::CompoundFile::open(&made).unwrap();
    let mut stream = file.read_path_capped("Workbook", 1 << 20).unwrap();
    let mut record = vec![0x31, 0, 16 + font.len() as u8, 0];
    record.extend([220, 0, 0, 0, 0xFF, 0x7F, 0x90, 1, 0, 0, 0, 0, 0, 0, font.len() as u8, 0]);
    record.extend(font.bytes());
    let mut at = 0;
    while at + 4 <= stream.len() {
        let len = u16::from_le_bytes([stream[at + 2], stream[at + 3]]) as usize;
        if stream[at..at + 2] == [0x85, 0] {
            let place = u32::from_le_bytes(stream[at + 4..at + 8].try_into().unwrap()) + record.len() as u32;
            stream[at + 4..at + 8].copy_from_slice(&place.to_le_bytes());
        }
        at += 4 + len;
    }
    let first = 4 + u16::from_le_bytes([stream[2], stream[3]]) as usize;
    stream.splice(first..first, record);
    compound(&[("Workbook", &stream)])
}

#[test]
fn an_old_sheet_needs_the_fonts_of_its_formats() {
    assert_eq!(names("a.xls", &old_sheet_file("Cell Face")), ["Cell Face"]);
}

const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn relations(items: &[(&str, &str)]) -> String {
    let items: String = items.iter().map(|(kind, target)| format!(r#"<Relationship Type="{RELS}/{kind}" Target="{target}"/>"#)).collect();
    format!("<Relationships>{items}</Relationships>")
}

fn drawn(face: &str) -> String {
    format!(r#"<p xmlns:a="a"><a:latin typeface="{face}"/></p>"#)
}

pub fn slides_file() -> Vec<u8> {
    slides_with("Text")
}

/// One slide with `text`, whose theme names fonts for Chinese and Hebrew too.
fn slides_with(text: &str) -> Vec<u8> {
    let slide = drawn("Slide Face").replace("</p>", &format!("<a:t>{text}</a:t></p>"));
    let master = drawn("Master Face").replace("</p>", "<a:ea typeface=\"+mn-ea\"/><a:cs typeface=\"+mn-cs\"/><a:t>中文</a:t></p>");
    package(&[
        ("ppt/presentation.xml", "<p/>"),
        ("ppt/_rels/presentation.xml.rels", &relations(&[("slide", "slides/slide1.xml"), ("slideMaster", "slideMasters/slideMaster1.xml")])),
        ("ppt/slides/slide1.xml", &slide),
        ("ppt/slides/_rels/slide1.xml.rels", &relations(&[("slideLayout", "../slideLayouts/slideLayout1.xml")])),
        ("ppt/slideLayouts/slideLayout1.xml", &drawn("Layout Face")),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels", &relations(&[("slideMaster", "../slideMasters/slideMaster1.xml")])),
        ("ppt/slideLayouts/slideLayout2.xml", &drawn("Unused Face")),
        ("ppt/slideMasters/slideMaster1.xml", &master),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            &relations(&[("slideLayout", "../slideLayouts/slideLayout2.xml"), ("theme", "../theme/theme1.xml")]),
        ),
        (
            "ppt/theme/theme1.xml",
            r#"<a:theme xmlns:a="a"><a:themeElements><a:fontScheme><a:majorFont><a:latin typeface="Heading Face"/><a:ea typeface="Unused Face"/></a:majorFont>
               <a:minorFont><a:latin typeface="Theme Face"/><a:ea typeface="Chinese Face"/><a:cs typeface="Hebrew Face"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#,
        ),
    ])
}

#[test]
fn slides_need_their_fonts_and_those_of_what_they_are_made_from() {
    assert_eq!(names("a.pptx", &slides_file()), ["Heading Face", "Layout Face", "Master Face", "Slide Face", "Theme Face"]);
}

#[test]
fn slides_need_the_theme_s_asian_and_complex_fonts_for_such_text() {
    let extra = |text: &str| {
        names("a.pptx", &slides_with(text)).into_iter().filter(|name| !names("a.pptx", &slides_file()).contains(name)).collect::<Vec<_>>()
    };
    assert_eq!(extra("中文"), ["Chinese Face"]);
    assert_eq!(extra("שלום"), ["Hebrew Face"]);
}

/// Two slides, each with a theme of its own, of which the first alone holds Chinese text.
#[test]
fn a_slide_s_text_calls_for_its_own_theme_s_fonts_only() {
    let mut parts = vec![
        ("ppt/presentation.xml".to_owned(), "<p/>".to_owned()),
        ("ppt/_rels/presentation.xml.rels".to_owned(), relations(&[("slide", "slides/slide1.xml"), ("slide", "slides/slide2.xml")])),
    ];
    for (n, text) in [(1, "中文"), (2, "Text")] {
        let theme =
            format!(r#"<theme><themeElements><fontScheme><minorFont><ea typeface="Chinese {n}"/></minorFont></fontScheme></themeElements></theme>"#);
        parts.extend([
            (format!("ppt/slides/slide{n}.xml"), format!("<p><t>{text}</t></p>")),
            (format!("ppt/slides/_rels/slide{n}.xml.rels"), relations(&[("slideLayout", &format!("../slideLayouts/slideLayout{n}.xml"))])),
            (format!("ppt/slideLayouts/slideLayout{n}.xml"), "<p/>".to_owned()),
            (
                format!("ppt/slideLayouts/_rels/slideLayout{n}.xml.rels"),
                relations(&[("slideMaster", &format!("../slideMasters/slideMaster{n}.xml"))]),
            ),
            (format!("ppt/slideMasters/slideMaster{n}.xml"), drawn("+mn-ea").replace("latin", "ea")),
            (format!("ppt/slideMasters/_rels/slideMaster{n}.xml.rels"), relations(&[("theme", &format!("../theme/theme{n}.xml"))])),
            (format!("ppt/theme/theme{n}.xml"), theme),
        ]);
    }
    let parts: Vec<(&str, &str)> = parts.iter().map(|(name, text)| (name.as_str(), text.as_str())).collect();
    assert_eq!(names("a.pptx", &package(&parts)), ["Chinese 1"]);
}

/// `count` slides of one layout, whose theme has "Theme Face" for its text and `heading` for its
/// headings.
pub fn slides_of_one_theme(count: usize, heading: &str) -> Vec<u8> {
    let theme = format!(
        r#"<theme><themeElements><fontScheme><majorFont><latin typeface="{heading}"/></majorFont><minorFont><latin typeface="Theme Face"/></minorFont></fontScheme></themeElements></theme>"#
    );
    let slides: Vec<String> = (1..=count).map(|n| format!("slides/slide{n}.xml")).collect();
    let shown: Vec<(&str, &str)> = slides.iter().map(|slide| ("slide", slide.as_str())).collect();
    let mut parts = vec![
        ("ppt/presentation.xml".to_owned(), "<p/>".to_owned()),
        ("ppt/_rels/presentation.xml.rels".to_owned(), relations(&shown)),
        ("ppt/slideLayouts/slideLayout1.xml".to_owned(), "<p/>".to_owned()),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels".to_owned(), relations(&[("slideMaster", "../slideMasters/slideMaster1.xml")])),
        ("ppt/slideMasters/slideMaster1.xml".to_owned(), "<p/>".to_owned()),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels".to_owned(), relations(&[("theme", "../theme/theme1.xml")])),
        ("ppt/theme/theme1.xml".to_owned(), theme),
    ];
    for n in 1..=count {
        parts.push((format!("ppt/slides/slide{n}.xml"), "<p/>".to_owned()));
        parts.push((format!("ppt/slides/_rels/slide{n}.xml.rels"), relations(&[("slideLayout", "../slideLayouts/slideLayout1.xml")])));
    }
    let parts: Vec<(&str, &str)> = parts.iter().map(|(name, text)| (name.as_str(), text.as_str())).collect();
    package(&parts)
}

/// A record of [MS-PPT] 2.3.1.
fn record(version: u16, kind: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = version.to_le_bytes().to_vec();
    bytes.extend(kind.to_le_bytes());
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(data);
    bytes
}

pub fn old_slides_file(document: u16, user_token: [u8; 4]) -> Vec<u8> {
    let mut entity: Vec<u8> = "Slide Face".encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    entity.resize(68, 0);
    let fonts = record(0xF, 0x07D5, &record(0, 0x0FB7, &entity));
    let stream = record(0xF, document, &record(0xF, 0x03F2, &fonts));
    let mut user = vec![0; 12];
    user.extend(user_token);
    // A compound file keeps a short stream apart; these are padded so both kinds are read.
    user.resize(5000, 0);
    compound(&[("PowerPoint Document", &stream), ("Current User", &user)])
}

#[test]
fn old_slides_need_the_fonts_of_their_table() {
    assert_eq!(names("a.ppt", &old_slides_file(0x03E8, [0; 4])), ["Slide Face"]);
}

#[test]
fn slides_with_other_records_say_their_fonts_are_not_known() {
    assert_eq!(fonts("a.ppt", &old_slides_file(0x1111, [0; 4])), Err(Unread::NotListed));
}

pub fn open_document_file() -> Vec<u8> {
    open_document_with("Text")
}

fn open_document_with(text: &str) -> Vec<u8> {
    let content = format!(
        r#"<d xmlns:style="s" xmlns:text="t"><automatic-styles><style:style style:name="P1" style:family="paragraph" style:parent-style-name="Base"/></automatic-styles>
           <body><text:p text:style-name="P1">{text}</text:p></body></d>"#
    );
    package(&[
        ("META-INF/manifest.xml", "<manifest/>"),
        (
            "styles.xml",
            r#"<d xmlns:style="s" xmlns:svg="v"><font-face-decls><style:font-face style:name="F1" svg:font-family="'Body Face'"/></font-face-decls>
               <styles><style:style style:name="Base" style:family="paragraph"><style:text-properties style:font-name="F1" style:font-name-asian="Chinese Face" style:font-name-complex="Hebrew Face"/></style:style>
               <style:style style:name="Other" style:family="paragraph"><style:text-properties style:font-name="Unused Face" style:font-name-asian="Unused Face"/></style:style></styles></d>"#,
        ),
        ("content.xml", &content),
    ])
}

#[test]
fn an_open_document_needs_the_fonts_of_the_styles_in_use() {
    assert_eq!(names("a.odt", &open_document_file()), ["Body Face"]);
    assert_eq!(names("a.odt", &open_document_with("中文")), ["Body Face", "Chinese Face"]);
    assert_eq!(names("a.odt", &open_document_with("שלום")), ["Body Face", "Hebrew Face"]);
}

/// Chinese text calls for the Chinese font of its own style, not for that of another in use.
#[test]
fn an_open_document_s_style_needs_its_asian_font_for_asian_text_in_it() {
    let style = |name: &str| {
        format!(
            r#"<style:style style:name="{name}" style:family="paragraph"><style:text-properties style:font-name="Body Face" style:font-name-asian="{name} Face"/></style:style>"#
        )
    };
    let content = format!(
        r#"<d xmlns:style="s" xmlns:text="t"><automatic-styles>{}{}</automatic-styles>
           <body><text:p text:style-name="Latin">Text</text:p><text:p text:style-name="Chinese"><text:s>中文</text:s></text:p></body></d>"#,
        style("Latin"),
        style("Chinese")
    );
    assert_eq!(names("a.odt", &package(&[("content.xml", &content)])), ["Body Face", "Chinese Face"]);
}

/// A span's own Chinese font stands in for its paragraph's; without one, the paragraph's shows.
#[test]
fn an_open_document_s_asian_text_has_the_font_of_the_nearest_style_that_names_one() {
    let needed = |span: &str| {
        let content = format!(
            r#"<d xmlns:style="s" xmlns:text="t"><automatic-styles><style:style style:name="P" style:family="paragraph"><style:text-properties style:font-name-asian="Outer Face"/></style:style>
               <style:style style:name="Own" style:family="text"><style:text-properties style:font-name-asian="Inner Face"/></style:style><style:style style:name="Plain" style:family="text"/></automatic-styles>
               <body><text:p text:style-name="P">Text <text:span text:style-name="{span}">中文</text:span></text:p></body></d>"#
        );
        names("a.odt", &package(&[("content.xml", &content)]))
    };
    assert_eq!(needed("Own"), ["Inner Face"]);
    assert_eq!(needed("Plain"), ["Outer Face"]);
}

/// A column of a table in a page header names the style of its cells.
#[test]
fn an_open_document_needs_the_fonts_of_a_header_s_table() {
    let styles = r#"<d xmlns:style="s" xmlns:table="a"><styles><style:style style:name="Cell" style:family="table-cell"><style:text-properties style:font-name="Cell Face" style:font-name-asian="Chinese Face"/></style:style></styles>
        <master-styles><style:master-page><table:table><table:table-column table:default-cell-style-name="Cell"/><table:table-cell>中文</table:table-cell></table:table></style:master-page></master-styles></d>"#;
    assert_eq!(names("a.odt", &package(&[("styles.xml", styles), ("content.xml", "<d><body/></d>")])), ["Cell Face", "Chinese Face"]);
}

/// A cell style and a paragraph style may share a name, and so may the styles of the page headers and of the text.
#[test]
fn an_open_document_s_styles_of_one_name_stay_apart() {
    let style = |family: &str, face: &str| {
        format!(
            r#"<style:style style:name="Same" style:family="{family}"><style:text-properties style:font-name="{face}" style:font-name-asian="{face} Asian"/></style:style>"#
        )
    };
    let text = r#"<text:p text:style-name="Same">中文</text:p>"#;
    let styles = format!(
        r#"<d xmlns:style="s" xmlns:text="t"><automatic-styles>{}</automatic-styles><master-styles><style:master-page>{text}</style:master-page></master-styles></d>"#,
        style("paragraph", "Header")
    );
    let content = format!(
        r#"<d xmlns:style="s" xmlns:text="t"><automatic-styles>{}{}</automatic-styles><body>{text}</body></d>"#,
        style("paragraph", "Body"),
        style("table-cell", "Cell")
    );
    assert_eq!(names("a.odt", &package(&[("styles.xml", &styles), ("content.xml", &content)])), ["Body", "Body Asian", "Header", "Header Asian"]);
}

/// The reading beside a word (ruby) names a text style, as a span does.
#[test]
fn an_open_document_needs_the_font_of_a_word_s_reading() {
    let content = r#"<d xmlns:style="s" xmlns:text="t"><automatic-styles><style:style style:name="Reading" style:family="text"><style:text-properties style:font-name="Reading Face" style:font-name-asian="Kana Face"/></style:style></automatic-styles>
        <body><text:p><text:ruby><text:ruby-base>漢字</text:ruby-base><text:ruby-text text:style-name="Reading">かんじ</text:ruby-text></text:ruby></text:p></body></d>"#;
    assert_eq!(names("a.odt", &package(&[("content.xml", content)])), ["Kana Face", "Reading Face"]);
}

#[test]
fn a_document_with_a_password_says_so() {
    let locked = compound(&[("EncryptionInfo", &[4; 64]), ("EncryptedPackage", &[7; 64])]);
    for name in ["a.docx", "a.xlsx", "a.pptx"] {
        assert_eq!(fonts(name, &locked), Err(Unread::Protected), "{name}");
    }
    assert_eq!(fonts("a.ppt", &old_slides_file(0x03E8, [0xDF, 0xC4, 0xD1, 0xF3])), Err(Unread::Protected));
    let manifest = r#"<manifest><file-entry><encryption-data/></file-entry></manifest>"#;
    assert_eq!(fonts("a.odt", &package(&[("META-INF/manifest.xml", manifest), ("content.xml", "scrambled")])), Err(Unread::Protected));
}
