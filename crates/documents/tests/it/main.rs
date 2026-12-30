//! Reads documents generated here: no file of another program is used.

mod design;
mod hostile;
mod office;

use std::path::PathBuf;

use craft::zip::{Compression, Writer};
use craft_font_documents::{NeededFont, Unread, read};

/// A folder of this test's own, removed with it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("craft-font-documents-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("a folder for the test");
        Folder(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).expect("the test's file");
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The fonts of a file called `name` that holds `bytes`.
fn fonts(name: &str, bytes: &[u8]) -> Result<Vec<NeededFont>, Unread> {
    let folder = Folder::new();
    read(&folder.file(name, bytes))
}

/// The names of the fonts, as [`NeededFont::name`] gives them.
fn names(name: &str, bytes: &[u8]) -> Vec<String> {
    let found = fonts(name, bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    found.iter().map(|font| font.name().to_owned()).collect()
}

fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = Writer::new();
    for (name, data) in parts {
        zip.add(name, data.as_bytes(), Compression::Deflated).expect("a part");
    }
    zip.finish().expect("a package")
}

/// A compound file, which is also what an Office document with a password is.
fn compound(streams: &[(&str, &[u8])]) -> Vec<u8> {
    craft::cfb::write_streams(craft::cfb::Version::V3, streams).expect("a compound file")
}
