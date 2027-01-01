//! The fixtures are the Hack and Ubuntu faces egui ships (`epaint_default_fonts`: Hack under the
//! MIT and Bitstream Vera licences, Ubuntu under the Ubuntu Font Licence), variants of them
//! edited in the test, and the app's own variable test font.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use craft::font_catalog::{Catalog, Os};
use craft_font_library::{FaceFlags, FileEntry, read_file};
use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

use super::*;
use crate::ledger::Ledger;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("craft-activation-conflicts-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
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

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// `font` with `change` applied to its `tag` table and the table's checksum updated, as a font
/// editor saves it: a different face with the same names.
fn edit(font: &[u8], tag: &[u8; 4], change: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let mut font = font.to_vec();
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

fn edited(font: &[u8]) -> Vec<u8> {
    edit(font, b"glyf", |glyf| glyf[glyf.len() / 2] ^= 1)
}

/// `font` with a `head.fontRevision` one higher.
fn newer(font: &[u8]) -> Vec<u8> {
    edit(font, b"head", |head| {
        let revision = be32(head, 4).wrapping_add(0x1_0000);
        head[4..8].copy_from_slice(&revision.to_be_bytes());
    })
}

fn unix() -> Places {
    Places { os: Os::Unix, shipped: Vec::new(), store: None }
}

fn index(places: Places, installed: Vec<PathBuf>) -> InstalledIndex {
    let mut index = InstalledIndex::new(places);
    index.refresh(&Catalog::of_files(installed));
    index
}

fn entry(path: &Path) -> FileEntry {
    read_file(path).unwrap()
}

fn conflicts(found: &Conflicts) -> Vec<&Conflict> {
    found.faces.iter().map(|f| &f.conflict).collect()
}

#[test]
fn an_identical_installed_face_is_installed() {
    let tmp = TempDir::new();
    let installed = tmp.write("system/Hack-Regular.ttf", HACK_REGULAR);
    let mine = tmp.write("library/Hack-Regular.ttf", HACK_REGULAR);
    let mut index = index(unix(), vec![installed.clone(), tmp.write("system/Ubuntu-Light.ttf", UBUNTU_LIGHT)]);

    let found = classify([&entry(&mine)], &mut index, &Ledger::default(), None);
    match conflicts(&found).as_slice() {
        [Conflict::Installed(face)] => assert_eq!(face.path, installed),
        other => panic!("{other:?}"),
    }
    assert!(found.faces[0].conflict.question().is_none());
}

#[test]
fn a_different_installed_face_with_the_name_asks_skip_first_until_activated_anyway() {
    let tmp = TempDir::new();
    let installed = tmp.write("system/Hack-Regular.ttf", &edited(HACK_REGULAR));
    let mine = entry(&tmp.write("library/Hack-Regular.ttf", HACK_REGULAR));
    let mut index = index(unix(), vec![installed.clone()]);
    let mut ledger = Ledger::default();

    let found = classify([&mine], &mut index, &ledger, None);
    let [Finding { conflict: conflict @ Conflict::WithInstalled { others, .. }, .. }] = found.faces.as_slice() else { panic!("{found:?}") };
    assert_eq!(conflict.question(), Some(Answer::Skip));
    assert_eq!(others[0].origin, Origin::User);

    ledger.choices.push(choice(mine.faces[0].id, &others[0]).unwrap());
    let found = classify([&mine], &mut index, &ledger, None);
    assert!(matches!(conflicts(&found).as_slice(), [Conflict::WithInstalled { remembered: true, .. }]), "{found:?}");
    assert!(found.faces[0].conflict.question().is_none());

    // A new version of the installed file asks again.
    std::fs::write(&installed, edit(HACK_REGULAR, b"glyf", |glyf| glyf[glyf.len() / 3] ^= 1)).unwrap();
    let found = classify([&mine], &mut index, &ledger, None);
    assert_eq!(found.faces[0].conflict.question(), Some(Answer::Skip));
}

#[test]
fn a_face_the_system_ships_blocks_without_a_question() {
    let tmp = TempDir::new();
    let installed = tmp.write("system/Hack-Regular.ttf", &edited(HACK_REGULAR));
    let mine = entry(&tmp.write("library/Hack-Regular.ttf", HACK_REGULAR));
    let places = Places { shipped: vec![tmp.0.join("system")], ..unix() };
    let mut index = index(places, vec![installed]);

    let found = classify([&mine], &mut index, &Ledger::default(), None);
    assert!(matches!(conflicts(&found).as_slice(), [Conflict::OsShipped(face)] if face.origin == Origin::OsShipped), "{found:?}");
    assert!(found.faces[0].conflict.question().is_none());
}

#[cfg(unix)]
#[test]
fn our_registered_files_are_never_installed_conflicts() {
    use craft_font_library::Stamp;

    use crate::backend::Artifact;
    use crate::ledger::{FileState, LedgerFile};

    let tmp = TempDir::new();
    let ours = tmp.write("other-library/Hack-Regular.ttf", &edited(HACK_REGULAR));
    let in_link_dir = tmp.write("links/Hack-Regular.ttf", &edited(HACK_REGULAR));
    let hard_link = tmp.0.join("system/Hack-Regular.ttf");
    std::fs::create_dir_all(hard_link.parent().unwrap()).unwrap();
    std::fs::hard_link(&ours, &hard_link).unwrap();
    let mine = entry(&tmp.write("library/Hack-Regular.ttf", HACK_REGULAR));
    let theirs = entry(&ours);
    let mut ledger = Ledger::default();
    ledger.files.push(LedgerFile {
        path: ours.clone(),
        sha256: crate::journal::sha256_file(&ours).unwrap(),
        stamp: Stamp::at(&ours).unwrap(),
        faces: theirs.faces.iter().map(|f| f.id).collect(),
        postscript: theirs.faces.iter().map(|f| f.postscript_name.clone().unwrap_or_default()).collect(),
        state: FileState::Active,
        artifact: Artifact::Link { link: tmp.0.join("links/x.ttf"), target: ours.clone() },
        extra: serde_json::Map::new(),
    });
    let mut index = index(unix(), vec![ours.clone(), hard_link, in_link_dir]);

    let found = classify([&mine], &mut index, &ledger, Some(&tmp.0.join("links")));
    match conflicts(&found).as_slice() {
        [conflict @ Conflict::WithActive(active)] => {
            assert_eq!(active[0].path, ours);
            assert_eq!(active[0].face, Some(theirs.faces[0].id));
            assert_eq!(conflict.question(), Some(Answer::KeepActive));
        }
        other => panic!("{other:?}"),
    }
    for name in ["Hack", "Hack-Regular"] {
        let found = classify([&file_named(&mine, name, "Regular")], &mut index, &ledger, Some(&tmp.0.join("links")));
        assert_eq!(found, Conflicts::default(), "nor for a font whose file is called {name}");
    }
}

/// `entry`, of one face with the style `style`, as a web font without names in a file called `family`.
fn file_named(entry: &FileEntry, family: &str, style: &str) -> FileEntry {
    let mut entry = entry.clone();
    let face = &mut entry.faces[0];
    (face.family, face.style, face.postscript_name) = (family.to_owned(), style.to_owned(), None);
    face.flags = face.flags.with(FaceFlags::FILE_NAMED, true);
    entry
}

/// Ubuntu Light without its typographic names: its only family is Ubuntu Light.
fn legacy_only(font: &[u8]) -> Vec<u8> {
    edit(font, b"name", |name| {
        let records = usize::from(u16::from_be_bytes([name[2], name[3]]));
        for id in (0..records).map(|i| 6 + 12 * i + 6) {
            if [[0, 16], [0, 17]].contains(&[name[id], name[id + 1]]) {
                name[id] = 1;
            }
        }
    })
}

/// Hack called Häck, in one character for the ä.
fn accented(font: &[u8]) -> Vec<u8> {
    edit(font, b"name", |name| {
        let hack: Vec<u8> = "Hack".encode_utf16().flat_map(u16::to_be_bytes).collect();
        for at in 0..name.len() - hack.len() {
            if name[at..].starts_with(&hack) {
                name[at + 3] = 0xE4;
            }
        }
    })
}

/// Hack with the style Light, and without its full name unless `full`.
fn light(font: &[u8], full: bool) -> Vec<u8> {
    edit(font, b"name", |name| {
        let short = |name: &[u8], at: usize| usize::from(u16::from_be_bytes([name[at], name[at + 1]]));
        let light: Vec<u8> = "Light".encode_utf16().flat_map(u16::to_be_bytes).collect();
        let (records, strings) = (short(name, 2), short(name, 4));
        for at in (0..records).map(|i| 6 + 12 * i) {
            let (mac, id) = (short(name, at) == 1, short(name, at + 6));
            if (id == 4 && !full) || (id == 2 && mac) {
                name[at + 6] = 1;
            } else if id == 2 {
                name[at + 9] = u8::try_from(light.len()).unwrap();
                let text = strings + short(name, at + 10);
                name[text..text + light.len()].copy_from_slice(&light);
            }
        }
    })
}

/// The web font's own full name stays in its plain copy, so the one made from the file's name, which
/// an installed font has, blocks nothing.
#[test]
fn a_full_name_the_plain_copy_doesn_t_get_is_not_asked_about() {
    let tmp = TempDir::new();
    let installed = tmp.write("system/Ubuntu-Legacy.ttf", &legacy_only(UBUNTU_LIGHT));
    let mut index = index(Places { os: Os::MacOs, shipped: vec![tmp.0.join("system")], store: None }, vec![installed]);
    for full in [true, false] {
        let web = entry(&tmp.write("library/web.ttf", &light(&edited(HACK_REGULAR), full)));
        assert_eq!(web.faces[0].style, "Light");
        let mine = file_named(&web, "Ubuntu", "Light");
        let found = classify([&mine], &mut index, &Ledger::default(), None);
        assert_eq!(found.faces.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), if full { vec![] } else { vec!["Ubuntu Light"] });
    }
    // Its own full name is the installed font's too.
    let web = entry(&tmp.write("library/web.ttf", &light(&edited(UBUNTU_LIGHT), true)));
    let found = classify([&file_named(&web, "Ubuntu", "Light")], &mut index, &Ledger::default(), None);
    assert_eq!(found.faces.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Ubuntu Light"]);
}

/// The system ships one font. Ubuntu Light has the family Ubuntu, and Ubuntu Light for older
/// programs; Hack has the full name Hack Regular; the variable font has an instance called Bold.
#[test]
fn a_font_named_after_its_file_asks_before_it_takes_a_name_of_an_installed_font() {
    let tmp = TempDir::new();
    let ubuntu = tmp.write("system/Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let ubuntu_legacy = tmp.write("system/Ubuntu-Legacy.ttf", &legacy_only(UBUNTU_LIGHT));
    let hack = tmp.write("system/Hack-Regular.ttf", HACK_REGULAR);
    let accented = tmp.write("system/Accented.ttf", &accented(HACK_REGULAR));
    let slider = tmp.write("system/Slider.ttf", include_bytes!("../../../../apps/fontcraft/src/library/testdata/SliderTest-Variable.ttf"));
    let web = entry(&tmp.write("library/web.ttf", &edited(HACK_REGULAR)));
    // The installed font, the web font's file name and style, then the question: the name it is
    // about, and how many installed files and which kind of font.
    type Case<'a> = (Os, &'a Path, &'a str, &'a str, Option<(&'a str, usize, Option<&'a str>)>);
    let cases: [Case<'_>; 23] = [
        (Os::Unix, &ubuntu, "UBUNTU", "Regular", Some(("UBUNTU", 1, None))),
        (Os::Unix, &ubuntu, "ubuntulight", "Regular", Some(("ubuntulight", 1, None))),
        (Os::MacOs, &ubuntu, "ubuntulight", "Regular", Some(("ubuntulight", 1, None))),
        (Os::Unix, &ubuntu, "ubuntu_light", "Regular", Some(("ubuntu_light", 1, None))),
        (Os::Windows, &ubuntu, "ubuntu light", "Regular", Some(("ubuntu light", 1, None))),
        (Os::Unix, &ubuntu, "Ubuntu Two", "Regular", None),
        (Os::Windows, &ubuntu, "Hack", "Regular", None),
        // Only the full name made from the file's name and the style is taken.
        (Os::MacOs, &ubuntu_legacy, "Ubuntu", "Light", Some(("Ubuntu Light", 1, None))),
        (Os::MacOs, &ubuntu_legacy, "Ubuntu", "Regular", None),
        // An installed full name, and a PostScript name.
        (Os::Windows, &hack, "Hack Regular", "Regular", Some(("Hack Regular", 1, None))),
        (Os::MacOs, &hack, "hack-regular", "Regular", Some(("hack-regular", 1, None))),
        (Os::Unix, &hack, "hack-regular", "Regular", Some(("hack-regular", 1, None))),
        (Os::Windows, &hack, "hack_regular", "Regular", Some(("hack_regular", 1, None))),
        (Os::MacOs, &hack, "Hack-Bold", "Regular", None),
        // The names of a variable font's instance.
        (Os::MacOs, &slider, "Slider Test Bold", "Regular", Some(("Slider Test Bold", 1, None))),
        (Os::Windows, &slider, "SliderTest-Bold", "Regular", Some(("SliderTest-Bold", 1, None))),
        (Os::MacOs, &slider, "Slider Test Italic", "Regular", None),
        // The ä as a letter and an accent.
        (Os::MacOs, &accented, "ha\u{308}ck", "Regular", Some(("ha\u{308}ck", 1, None))),
        (Os::MacOs, &accented, "hack", "Regular", None),
        (Os::Unix, &ubuntu, "Sans-Serif", "Regular", Some(("Sans-Serif", 0, Some("sans-serif")))),
        (Os::Unix, &ubuntu, "Sans-Serif", "Light", Some(("Sans-Serif", 0, Some("sans-serif")))),
        (Os::Unix, &ubuntu, "sans serif", "Regular", None),
        (Os::MacOs, &ubuntu, "sans-serif", "Regular", None),
    ];
    for (os, installed, family, style, expected) in cases {
        let what = format!("{family} {style} on {os:?}");
        let mut index = index(Places { os, shipped: vec![tmp.0.join("system")], store: None }, vec![installed.to_path_buf()]);
        let mine = file_named(&web, family, style);
        let mut ledger = Ledger::default();
        let found = classify([&mine], &mut index, &ledger, None);
        let Some(expected) = expected else {
            assert_eq!(found, Conflicts::default(), "{what}");
            continue;
        };
        let [Finding { name, conflict: conflict @ Conflict::WithInstalled { others, generic, .. }, .. }] = found.faces.as_slice() else {
            panic!("{what}: {found:?}")
        };
        assert_eq!((name.as_str(), others.len(), generic.as_deref()), expected, "{what}");
        assert_eq!(conflict.question(), Some(Answer::Skip), "{what}");

        ledger.choices.extend(others.iter().filter_map(|other| choice(mine.faces[0].id, other)));
        ledger.choices.extend(generic.as_deref().map(|name| generic_choice(mine.faces[0].id, name)));
        let found = classify([&mine], &mut index, &ledger, None);
        assert_eq!(found.faces[0].conflict.question(), None, "{what}: the choice is remembered");

        let mut named = mine;
        named.faces[0].flags = web.faces[0].flags;
        let found = classify([&named], &mut index, &Ledger::default(), None);
        assert_eq!(found, Conflicts::default(), "{what}: a family name the font has isn't compared");
    }
}

/// A variable web font's instance is called as a font the system ships is: after the file, or by a
/// PostScript name of its own, which the plain copy keeps.
#[test]
fn a_variable_font_named_after_its_file_is_blocked_only_by_a_postscript_name_of_its_own() {
    let tmp = TempDir::new();
    let shipped = tmp.write("system/Hack-Regular.ttf", &edited(HACK_REGULAR));
    let font = file_named(&entry(&tmp.write("library/Hack.ttf", HACK_REGULAR)), "Hack", "Regular");
    let mut index = index(Places { shipped: vec![tmp.0.join("system")], ..unix() }, vec![shipped]);
    for from_file in [true, false] {
        let mut mine = font.clone();
        let mut instance = mine.faces[0].clone();
        (instance.id, instance.postscript_name) = (FaceId(1), Some("Hack-Regular".to_owned()));
        instance.flags = instance.flags.with(FaceFlags::INSTANCE, true).with(FaceFlags::FILE_POSTSCRIPT, from_file);
        mine.faces.push(instance);
        let found = classify([&mine], &mut index, &Ledger::default(), None);
        match conflicts(&found).as_slice() {
            [Conflict::WithInstalled { .. }] => assert!(from_file, "{found:?}"),
            [Conflict::WithInstalled { .. }, Conflict::OsShipped(_)] => assert!(!from_file, "{found:?}"),
            _ => panic!("{found:?}"),
        }
    }
}

#[test]
fn faces_of_one_batch_with_one_name_clash_and_the_newer_revision_comes_first() {
    let tmp = TempDir::new();
    let older = tmp.write("a/Hack-Regular.ttf", HACK_REGULAR);
    let newer = tmp.write("b/Hack-Regular.ttf", &newer(HACK_REGULAR));
    // The older revision was modified later: the revision decides first.
    let file = std::fs::File::options().write(true).open(&newer).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    let mut index = index(unix(), Vec::new());

    let found = classify([&entry(&older), &entry(&newer)], &mut index, &Ledger::default(), None);
    assert!(found.faces.is_empty(), "{found:?}");
    let [clash] = found.clashes.as_slice() else { panic!("{found:?}") };
    let order: Vec<&Path> = clash.faces.iter().map(|f| f.path.as_path()).collect();
    assert_eq!(order, [newer.as_path(), older.as_path()]);
}

#[test]
fn origin_follows_the_system_folders() {
    let mac = Places {
        os: Os::MacOs,
        shipped: vec!["/System/Library/Fonts".into(), "/System/Library/AssetsV2".into()],
        store: Some("/Users/u/Library/Fonts".into()),
    };
    let cases = [
        ("/System/Library/Fonts/Helvetica.ttc", Origin::OsShipped),
        ("/System/Library/AssetsV2/com_apple_MobileAsset_Font7/a/b.ttc", Origin::OsShipped),
        ("/Library/Fonts/Arial Unicode.ttf", Origin::User),
        ("/Users/u/Library/Fonts/Craft-Roboto-Roboto.ttf", Origin::FontStore),
        ("/Users/u/Library/Fonts/Hack-Regular.ttf", Origin::User),
        ("/System/Library/FontsExtra/a.ttf", Origin::User),
    ];
    for (path, origin) in cases {
        assert_eq!(mac.origin(Path::new(path)), origin, "{path}");
    }

    let windows = Places {
        os: Os::Windows,
        shipped: vec![r"C:\Windows\Fonts".into()],
        store: Some(r"C:\Users\u\AppData\Local\Microsoft\Windows\Fonts\Craft".into()),
    };
    let cases = [
        (r"C:\WINDOWS\FONTS\arial.ttf", Origin::OsShipped),
        (r"\\?\C:\Windows\Fonts\arial.ttf", Origin::OsShipped),
        (r"C:\Windows\FontsOld\arial.ttf", Origin::User),
        (r"C:\Users\u\AppData\Local\Microsoft\Windows\Fonts\Craft\Roboto\Roboto.ttf", Origin::FontStore),
        (r"C:\Users\u\AppData\Local\Microsoft\Windows\Fonts\Hack-Regular.ttf", Origin::User),
    ];
    for (path, origin) in cases {
        assert_eq!(windows.origin(Path::new(path)), origin, "{path}");
    }

    let linux = Places { os: Os::Unix, shipped: Vec::new(), store: Some("/home/u/.local/share/fonts/Craft".into()) };
    assert_eq!(linux.origin(Path::new("/home/u/.local/share/fonts/Craft/Roboto/Roboto.ttf")), Origin::FontStore);
    assert_eq!(linux.origin(Path::new("/home/u/.local/share/fonts/Hack-Regular.ttf")), Origin::User);
    assert_eq!(linux.origin(Path::new("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")), Origin::User);

    let mut env = FontEnv::from_process();
    env.os = Os::Unix;
    env.root = "/r".into();
    let linux = Places::for_env(&env, Some("/home/u/.local/share/fonts/Craft".into()));
    let cases = [
        ("/r/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", Origin::OsShipped),
        ("/r/usr/X11R6/lib/X11/fonts/TTF/a.ttf", Origin::OsShipped),
        ("/r/usr/local/share/fonts/a.ttf", Origin::User),
        ("/r/usr/share/fontsextra/a.ttf", Origin::User),
        ("/home/u/.local/share/fonts/a.ttf", Origin::User),
        ("/home/u/.fonts/a.ttf", Origin::User),
        ("/home/u/.local/share/fonts/Craft/Roboto/Roboto.ttf", Origin::FontStore),
    ];
    for (path, origin) in cases {
        assert_eq!(linux.origin(Path::new(path)), origin, "{path}");
    }
}
