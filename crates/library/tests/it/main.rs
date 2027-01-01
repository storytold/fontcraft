//! The library's model over real font files. The fixtures are the Hack and Ubuntu faces egui
//! ships (`epaint_default_fonts`: Hack under the MIT and Bitstream Vera licences, Ubuntu under
//! the Ubuntu Font Licence), written into a fresh folder for each test.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_font_library::{FaceId, Snapshot, scan};
use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

mod installed;
mod service;

/// A folder of its own under the system's temporary folder, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("craft-font-library-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn write(&self, path: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build(roots: &[PathBuf]) -> Snapshot {
    Snapshot::build(1, roots, Arc::default(), scan(roots).into_iter().map(Arc::new))
}

/// `font` with one byte of its `glyf` table changed and that table's checksum updated, as a font
/// editor saves it.
fn edited(font: &[u8]) -> Vec<u8> {
    with_table_changed(font, b"glyf", |glyf| glyf[glyf.len() / 2] ^= 0x01)
}

/// `font` with its `tag` table changed in place by `change`, and that table's checksum updated.
fn with_table_changed(font: &[u8], tag: &[u8; 4], change: impl Fn(&mut [u8])) -> Vec<u8> {
    let mut font = font.to_vec();
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == tag).unwrap();
    let (offset, len) = (be32(&font, record + 8) as usize, be32(&font, record + 12) as usize);
    change(&mut font[offset..offset + len]);
    let mut data = font[offset..offset + len].to_vec();
    data.resize(len.next_multiple_of(4), 0);
    let sum = data.chunks(4).fold(0u32, |sum, w| sum.wrapping_add(be32(w, 0)));
    font[record + 4..record + 8].copy_from_slice(&sum.to_be_bytes());
    font
}

fn hack_id(snapshot: &Snapshot) -> FaceId {
    let family = snapshot.families.iter().find(|f| f.name.contains("Hack")).unwrap();
    snapshot.faces_of(family)[0].id
}

#[test]
fn a_face_is_one_face_wherever_it_is_and_a_new_one_when_edited() {
    let tmp = TempDir::new();
    let a = tmp.0.join("a");
    let b = tmp.0.join("b");
    tmp.write("a/Hack-Regular.ttf", HACK_REGULAR);
    tmp.write("a/Ubuntu-Light.ttf", UBUNTU_LIGHT);
    tmp.write("b/more/copied.ttf", HACK_REGULAR);
    tmp.write("b/broken.ttf", &HACK_REGULAR[..200]);

    let snapshot = build(&[a.clone(), b.clone()]);
    let hack = snapshot.face(hack_id(&snapshot)).unwrap();
    assert_eq!(snapshot.copies(hack).len(), 2, "the copy and the original are one face");
    assert!(snapshot.preferred(hack).unwrap().0.key.path.starts_with(&a));
    let flipped = build(&[b.clone(), a.clone()]);
    let hack_flipped = flipped.face(hack.id).unwrap();
    assert!(flipped.preferred(hack_flipped).unwrap().0.key.path.starts_with(&b), "the preferred copy follows the folder order");
    assert!(snapshot.files.iter().any(|f| f.faces.is_empty()), "a damaged file is kept, without faces");
    assert!(!snapshot.families.iter().any(|f| f.versions));

    tmp.write("b/edited.ttf", &edited(HACK_REGULAR));
    let after = build(&[a, b]);
    let family = after.family_of(after.face(hack.id).unwrap()).unwrap();
    assert_eq!(after.faces_of(family).len(), 2, "an edited table makes a new face");
    assert!(family.versions, "two faces with one PostScript name are versions");
}

#[test]
fn a_file_overwritten_in_place_replaces_its_face() {
    let tmp = TempDir::new();
    let path = tmp.write("fonts/Hack-Regular.ttf", HACK_REGULAR);
    let roots = [tmp.0.join("fonts")];
    let before = build(&roots);
    std::fs::write(Path::new(&path), edited(HACK_REGULAR)).unwrap();
    let after = build(&roots);
    let replaced = after.replaced_since(&before);
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].old, hack_id(&before));
    assert_eq!(replaced[0].new, hack_id(&after));
    assert_ne!(replaced[0].old, replaced[0].new);
}
