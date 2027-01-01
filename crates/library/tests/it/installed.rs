//! Installed fonts beside the library's: one snapshot, views and counts that tell them apart, and
//! a library snapshot without them.

use std::path::PathBuf;
use std::sync::Arc;

use craft::i18n::Folder;
use craft_font_library::{
    ActivationIndex, FaceActivity, FaceId, FileEntry, Installed, LibraryService, MarksStore, Options, Origin, QueryEngine, Replaced, Snapshot, View,
    Wake, WatchMode, cache, read_file, scan,
};
use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

use crate::service::{has_hack, start, wait_for};
use crate::{TempDir, edited, hack_id, with_table_changed};

const TODAY: u32 = 20_000;

fn family<'a>(snapshot: &'a Snapshot, name: &str) -> Option<&'a craft_font_library::Family> {
    snapshot.families.iter().find(|f| &*f.name == name)
}

/// `entry` as another font: its faces renamed to the family `name`, with new ids.
fn renamed(entry: &FileEntry, name: &str, salt: u128) -> Arc<FileEntry> {
    let mut entry = entry.clone();
    entry.key.path = entry.key.path.with_file_name(format!("{name}.ttf"));
    for face in &mut entry.faces {
        face.family = name.to_owned();
        face.id = FaceId(face.id.0 ^ salt);
    }
    Arc::new(entry)
}

/// A library folder holding Hack; installed in the system: the same Hack, an edited Hack, a
/// private family and a family of its own; installed by a font store: Ubuntu.
fn mixed(tmp: &TempDir) -> Snapshot {
    let root = tmp.0.join("library");
    tmp.write("library/Hack-Regular.ttf", HACK_REGULAR);
    let same = tmp.write("system/Hack-Regular.ttf", HACK_REGULAR);
    let changed = tmp.write("system/Hack-Edited.ttf", &edited(HACK_REGULAR));
    let ubuntu = tmp.write("store/Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let read = |path: &PathBuf| Arc::new(read_file(path).unwrap());
    let ubuntu_entry = read(&ubuntu);
    let private = renamed(&ubuntu_entry, ".Private UI", 1);
    let system_only = renamed(&ubuntu_entry, "Systemic", 2);
    let mut installed = Installed::new();
    for path in [&same, &changed, &private.key.path, &system_only.key.path] {
        installed.insert(path.clone(), Origin::System);
    }
    installed.insert(ubuntu.clone(), Origin::Store);
    let mut files: Vec<Arc<FileEntry>> = scan(std::slice::from_ref(&root)).into_iter().map(Arc::new).collect();
    files.extend([read(&same), read(&changed), ubuntu_entry, private, system_only]);
    let mut snapshot = Snapshot::build(1, &[root], Arc::new(installed), files);
    for face in &mut snapshot.faces {
        face.added_day = TODAY;
    }
    snapshot
}

#[test]
fn installed_fonts_join_the_library_families_and_stay_out_of_the_library_snapshot() {
    let tmp = TempDir::new();
    let snapshot = mixed(&tmp);

    let hack = family(&snapshot, "Hack").unwrap();
    assert!(hack.in_library());
    assert_eq!(hack.installed_origin(), None, "a family in the library keeps its look");
    let faces = snapshot.faces_of(hack);
    assert_eq!(faces.len(), 2, "the same face in the library and the system is one face; the edited one is another");
    let same = snapshot.face(hack_id(&snapshot)).unwrap();
    assert_eq!(snapshot.copies(same).len(), 2);
    assert!(same.in_library());
    assert!(snapshot.preferred(same).unwrap().0.key.path.starts_with(tmp.0.join("library")), "the library's copy is preferred");
    let other = faces.iter().find(|f| f.id != same.id).unwrap();
    assert_eq!(other.installed_origin(), Some(Origin::System));
    assert!(hack.versions);

    assert_eq!(family(&snapshot, "Ubuntu").unwrap().installed_origin(), Some(Origin::Store));
    assert_eq!(family(&snapshot, "Systemic").unwrap().installed_origin(), Some(Origin::System));
    assert!(!snapshot.families.iter().any(|f| f.name.starts_with('.')), "private system families are left out");

    let library = snapshot.library_only(2);
    assert_eq!(library.families.len(), 1);
    let hack = family(&library, "Hack").unwrap();
    assert_eq!(library.faces_of(hack).len(), 1);
    assert_eq!(library.copies(&library.faces_of(hack)[0]).len(), 1);
    assert!(library.files.iter().all(|f| f.key.path.starts_with(tmp.0.join("library"))));
}

#[test]
fn activation_views_count_only_the_library_and_installed_views_narrow_by_origin() {
    let tmp = TempDir::new();
    let snapshot = mixed(&tmp);
    let marks = MarksStore::in_memory();
    let mut engine = QueryEngine::new(Folder::new("en"));
    engine.set_today(TODAY);
    let mut counts = |state: FaceActivity| {
        engine.set_activation(Arc::new(ActivationIndex::build(&snapshot, |_| state)));
        engine.counts(&snapshot, &marks).clone()
    };

    let active = counts(FaceActivity::Active);
    assert_eq!(active.all as usize, snapshot.families.len(), "All holds the installed families");
    assert!(active.all > active.library);
    assert_eq!((active.active, active.inactive), (active.library, 0));
    let inactive = counts(FaceActivity::Inactive);
    assert_eq!((inactive.active, inactive.inactive), (0, inactive.library));
    assert_eq!(counts(FaceActivity::Waiting).attention, active.library);

    assert!(active.store < active.installed && active.system < active.installed);
    let mut names = |view: View| -> Vec<String> {
        let results = engine.view(&snapshot, &marks, &view);
        results.families(&snapshot).map(|f| f.name.to_string()).collect()
    };
    assert_eq!(names(View::Installed(Some(Origin::Store))), ["Ubuntu"]);
    assert_eq!(names(View::Folders), ["Hack"]);
    assert!(!names(View::Recent).contains(&"Systemic".to_owned()), "families only in the system are not recent");
    assert!(names(View::Recent).contains(&"Ubuntu".to_owned()));
}

#[test]
fn the_library_service_reads_installed_fonts_beside_its_folders() {
    let tmp = TempDir::new();
    tmp.write("library/Hack-Regular.ttf", HACK_REGULAR);
    let ubuntu = tmp.write("store/Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let cache = tmp.0.join("cache").join(craft_font_library::cache::FILE_NAME);
    let has_ubuntu = |s: &Snapshot| s.families.iter().any(|f| f.name.contains("Ubuntu"));
    let listed = vec![(ubuntu.clone(), Origin::Store)];
    {
        let (library, wakes) = start(vec![tmp.0.join("library")], Some(&cache));
        library.set_installed(listed.clone());
        wait_for(&library, &wakes, |s| has_hack(s) && has_ubuntu(s) && s.files.iter().all(|f| f.analyzed));
        let own = library.library_snapshot();
        assert!(has_hack(&own) && !has_ubuntu(&own));

        library.set_installed(Vec::new());
        wait_for(&library, &wakes, |s| !has_ubuntu(s));
        assert_eq!(library.library_snapshot().generation, own.generation, "installed changes leave the library snapshot alone");

        library.set_installed(listed.clone());
        wait_for(&library, &wakes, has_ubuntu);
        library.set_roots(Vec::new());
        let after = wait_for(&library, &wakes, |s| !has_hack(s));
        assert!(has_ubuntu(&after), "removing a library folder keeps the installed fonts");
        library.set_roots(vec![tmp.0.join("library")]);
        wait_for(&library, &wakes, has_hack);
    }

    let index = craft_font_library::cache::read(&cache).unwrap();
    assert_eq!(index.installed.iter().map(|f| (f.path.clone(), f.origin)).collect::<Vec<_>>(), listed);
    let (library, wakes) = start(vec![tmp.0.join("library")], Some(&cache));
    let first = wait_for(&library, &wakes, |s| !s.families.is_empty());
    assert!(has_ubuntu(&first), "a start shows the cached installed fonts before the app lists them");
}

/// `font` with the "Hack" of its names changed to ".ack": a private system family.
fn private(font: &[u8]) -> Vec<u8> {
    with_table_changed(font, b"name", |names| {
        for hack in [&b"Hack"[..], b"\0H\0a\0c\0k"] {
            let first = hack.len() / 4 - 1;
            while let Some(at) = names.windows(hack.len()).position(|w| w == hack) {
                names[at + first] = b'.';
            }
        }
    })
}

/// Marks stay on a face while the library still lists it. An installed copy keeps it listed,
/// unless its family is a private one.
#[test]
fn a_face_left_only_in_a_private_installed_font_counts_as_replaced() {
    for is_private in [false, true] {
        let font = if is_private { private(HACK_REGULAR) } else { HACK_REGULAR.to_vec() };
        let tmp = TempDir::new();
        let own = tmp.write("library/font.ttf", &font);
        let installed = tmp.write("system/font.ttf", &font);
        let (library, wakes) = start(vec![tmp.0.join("library")], None);
        library.set_installed(vec![(installed, Origin::System)]);
        let old = wait_for(&library, &wakes, |s| s.files.len() == 2).faces[0].id;

        std::fs::write(&own, edited(&font)).unwrap();
        library.rescan();
        let is_new = |s: &Snapshot| s.faces.iter().find(|f| f.id != old).map(|f| f.id);
        let after = wait_for(&library, &wakes, |s| is_new(s).is_some() && !library.rescanning());
        assert_eq!(after.face(old).is_none(), is_private, "private {is_private}: gone from the library");
        let replaced = Replaced { old, new: is_new(&after).unwrap() };
        assert_eq!(library.pending_replaced().contains(&replaced), is_private, "private {is_private}: replaced");
    }
}

/// A copy of a face can be installed while the library is closed: its file is read only once the
/// installed fonts are listed, after the library's folders.
#[test]
fn a_face_is_not_replaced_before_the_installed_fonts_are_read() {
    for copy_installed in [true, false] {
        let tmp = TempDir::new();
        let own = tmp.write("library/font.ttf", HACK_REGULAR);
        let cache = tmp.0.join("cache").join(cache::FILE_NAME);
        let old = {
            let (library, wakes) = start(vec![tmp.0.join("library")], Some(&cache));
            hack_id(&wait_for(&library, &wakes, has_hack))
        };
        std::fs::write(&own, edited(HACK_REGULAR)).unwrap();
        let installed = if copy_installed { vec![(tmp.write("system/font.ttf", HACK_REGULAR), Origin::System)] } else { Vec::new() };

        let (send, wakes) = std::sync::mpsc::channel();
        let wake: Wake = Arc::new(move || {
            let _ = send.send(());
        });
        let options = Options { cache: Some(cache), watch: WatchMode::Poll, awaits_installed: true, ..Options::default() };
        let library = LibraryService::start(vec![tmp.0.join("library")], options, wake);
        // A rescan ends after what was sent before it: the start's scan, then the list.
        let rescanned = || {
            library.rescan();
            wait_for(&library, &wakes, |_| !library.rescanning())
        };
        rescanned();
        assert!(library.pending_replaced().is_empty(), "copy installed {copy_installed}: nothing replaced before the list");

        library.set_installed(installed);
        let after = rescanned();
        assert_eq!(after.face(old).is_some(), copy_installed, "copy installed {copy_installed}: still listed");
        let expected = if copy_installed { vec![] } else { vec![Replaced { old, new: hack_id(&after) }] };
        assert_eq!(library.pending_replaced(), expected, "copy installed {copy_installed}");
    }
}
