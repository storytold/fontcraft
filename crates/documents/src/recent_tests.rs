use std::path::{Path, PathBuf};

use super::{Place, Recent, file_url, link_targets};
use crate::opened::tests::Folder;

/// A shell link ([MS-SHLLINK]) to `target`: on a volume, with the path in bytes and, when `wide`,
/// in Unicode too.
pub(crate) fn link(target: &[u8], wide: Option<&str>) -> Vec<u8> {
    let mut file = vec![0; 0x4C];
    file[0] = 0x4C;
    // An item list, a LinkInfo and Unicode string data.
    file[0x14] = 0b1000_0011;
    file.extend([4, 0, 9, 9, 9, 9]);
    let header: u32 = if wide.is_some() { 0x24 } else { 0x1C };
    let suffix = header + target.len() as u32;
    let wide_base = suffix + 1;
    let wide_text: Vec<u8> = wide.map(|text| text.encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes).collect()).unwrap_or_default();
    let len = wide_base + wide_text.len() as u32;
    // The base path has no terminator of its own here: the suffix's place is its end.
    let mut info = Vec::new();
    for field in [len + 1, header, 1, 0, header, 0, suffix + 1] {
        info.extend(field.to_le_bytes());
    }
    if wide.is_some() {
        info.extend((wide_base + 1).to_le_bytes());
        info.extend((len - 1).to_le_bytes());
    }
    info.extend(target);
    info.extend([0, 0]);
    info.extend(wide_text);
    file.extend(info);
    file
}

#[test]
fn a_link_gives_the_path_it_was_made_for() {
    assert_eq!(link_targets(&link(br"C:\Work\a.docx", None)).first().map(String::as_str), Some(r"C:\Work\a.docx"));
    // The Unicode path comes first: the bytes can't hold it.
    assert_eq!(link_targets(&link(br"C:\Work\??.docx", Some(r"C:\Work\中文.docx")))[0], r"C:\Work\中文.docx");
    // Bytes alone don't name their code page, so the right reading is among several.
    assert!(link_targets(&link(b"C:\\\xCF\xF0.docx", None)).contains(&r"C:\Пр.docx".to_owned()));
}

#[test]
fn a_damaged_link_gives_no_panic() {
    let whole = link(br"C:\Work\a.docx", Some(r"C:\Work\a.docx"));
    for at in 0..whole.len() {
        link_targets(&whole[..at]);
        let mut changed = whole.clone();
        changed[at] = 0xFF;
        link_targets(&changed);
    }
}

#[test]
fn a_document_already_in_the_folder_is_not_news_until_it_is_opened_again() {
    let folder = Folder::new();
    let document = folder.file("old.docx", b"");
    let other = folder.file("new.docx", b"");
    let entry = |target: &Path| link(b"", Some(&target.to_string_lossy()));
    let link = folder.file("old.lnk", &entry(&document));
    let mut recent = Recent::new(Place::Links(folder.0.clone()));
    assert_eq!(recent.opened(), Vec::<PathBuf>::new());
    folder.file("new.lnk", &entry(&other));
    assert_eq!(recent.opened(), [other]);
    assert_eq!(recent.opened(), Vec::<PathBuf>::new());
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(link).and_then(|file| file.set_modified(later)).unwrap();
    assert_eq!(recent.opened(), [document]);
}

#[test]
fn a_bookmark_visited_again_is_news() {
    let folder = Folder::new();
    let list = |visits: &[(&str, u32)]| {
        let items: String = visits.iter().map(|(href, at)| format!(r#"<bookmark href="{href}" modified="0" visited="{at}"/>"#)).collect();
        format!(r#"<xbel version="1.0">{items}</xbel>"#)
    };
    let file = folder.file("recently-used.xbel", list(&[("file:///a.odt", 1), ("file:///b.odt", 1)]).as_bytes());
    let mut recent = Recent::new(Place::Bookmarks(file));
    assert_eq!(recent.opened(), Vec::<PathBuf>::new());
    folder.file("recently-used.xbel", list(&[("file:///a.odt", 1), ("file:///b.odt", 22), ("https://example.com/c.odt", 1)]).as_bytes());
    assert_eq!(recent.opened(), [file_url("file:///b.odt").unwrap()]);
}

#[test]
fn a_file_address_gives_its_path() {
    let path = if cfg!(windows) { "C:/My Work/é.odt" } else { "/My Work/é.odt" };
    let url = if cfg!(windows) { "file:///C:/My%20Work/%C3%A9.odt" } else { "file:///My%20Work/%C3%A9.odt" };
    assert_eq!(file_url(url), Some(PathBuf::from(path)));
    assert_eq!(file_url("file://elsewhere/a.odt"), None);
    assert_eq!(file_url("file:///a%2"), None);
    assert_eq!(file_url("https://example.com/a.odt"), None);
}
