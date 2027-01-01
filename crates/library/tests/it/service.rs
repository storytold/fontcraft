//! The running library: its index cache and its folder watch.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craft_font_library::{FileKey, LibraryService, Options, Replaced, Snapshot, Stamp, Wake, WatchMode, cache};
use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

use crate::{TempDir, edited, hack_id};

/// A library over `roots` that polls its folders often, with its wakes on the returned channel.
pub(crate) fn start(roots: Vec<PathBuf>, cache: Option<&Path>) -> (LibraryService, Receiver<()>) {
    let (send, wakes) = mpsc::channel();
    let wake: Wake = Arc::new(move || {
        let _ = send.send(());
    });
    let options =
        Options { cache: cache.map(Path::to_path_buf), watch: WatchMode::Poll, poll_every: Duration::from_millis(50), ..Options::default() };
    (LibraryService::start(roots, options, wake), wakes)
}

/// The first published snapshot that `done` accepts, waiting at most 20 s.
pub(crate) fn wait_for(library: &LibraryService, wakes: &Receiver<()>, done: impl Fn(&Snapshot) -> bool) -> Arc<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = library.snapshot();
        if done(&snapshot) {
            return snapshot;
        }
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for the library");
        if let Err(RecvTimeoutError::Disconnected) = wakes.recv_timeout(left) {
            panic!("the library's worker stopped");
        }
    }
}

pub(crate) fn has_hack(snapshot: &Snapshot) -> bool {
    snapshot.families.iter().any(|f| f.name.contains("Hack"))
}

#[test]
fn an_unusable_cache_is_read_again_and_written_anew() {
    let tmp = TempDir::new();
    tmp.write("fonts/Hack-Regular.ttf", HACK_REGULAR);
    let roots = vec![tmp.0.join("fonts")];
    let path = tmp.0.join("cache").join(cache::FILE_NAME);
    let run = || {
        let (library, wakes) = start(roots.clone(), Some(&path));
        wait_for(&library, &wakes, has_hack);
    };
    run();
    let good = std::fs::read(&path).expect("shutdown writes the cache");

    let mut corrupt = good.clone();
    *corrupt.last_mut().unwrap() ^= 0xff;
    let truncated = good[..good.len() / 2].to_vec();
    for bad in [corrupt, truncated] {
        std::fs::write(&path, &bad).unwrap();
        assert!(cache::read(&path).is_err());
        run();
        let index = cache::read(&path).expect("the cache is written again");
        assert!(index.files.iter().any(|f| !f.faces.is_empty()), "the fonts were read again");
    }
}

/// Gives the index at `path` the version whose files were read without unnamed fonts.
fn make_version_10(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    bytes[8..12].copy_from_slice(&10u32.to_le_bytes());
    std::fs::write(path, bytes).unwrap();
}

#[cfg(unix)]
#[test]
fn a_file_to_read_again_that_cannot_be_read_keeps_its_fonts_until_it_can() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = TempDir::new();
    let font = tmp.write("fonts/Hack-Regular.otc", HACK_REGULAR);
    let roots = vec![tmp.0.join("fonts")];
    let path = tmp.0.join("cache").join(cache::FILE_NAME);
    {
        let (library, wakes) = start(roots.clone(), Some(&path));
        wait_for(&library, &wakes, has_hack);
    }
    let allow = |mode: u32| std::fs::set_permissions(&font, std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0o000);
    // The system's administrator may read it all the same.
    if std::fs::File::open(&font).is_ok() {
        return;
    }
    // The file is as it was when the index was saved.
    let mut index = cache::read(&path).unwrap();
    index.files[0].key.stamp = Stamp::at(&font).unwrap();
    cache::write(&path, &index).unwrap();
    make_version_10(&path);

    let (library, wakes) = start(roots, Some(&path));
    let is_read = |s: &Snapshot| s.files.iter().any(|f| Stamp::at(&font) == Some(f.key.stamp));
    library.rescan();
    let unread = wait_for(&library, &wakes, |_| !library.rescanning());
    assert!(has_hack(&unread) && !is_read(&unread));
    allow(0o644);
    library.rescan();
    assert!(has_hack(&wait_for(&library, &wakes, is_read)));
}

#[test]
fn an_index_from_before_unnamed_fonts_moves_no_marks_off_a_face_an_offline_folder_holds() {
    let tmp = TempDir::new();
    let a = tmp.write("a/Hack-Regular.ttf", HACK_REGULAR);
    // By its extension it can be a collection, so it is one of the files read again.
    let b = tmp.write("b/Hack-Regular.otc", HACK_REGULAR);
    let (online, offline) = (tmp.0.join("b"), tmp.0.join("b-offline"));
    let roots = vec![tmp.0.join("a"), online.clone()];
    let path = tmp.0.join("cache").join(cache::FILE_NAME);
    let old = {
        let (library, wakes) = start(roots.clone(), Some(&path));
        hack_id(&wait_for(&library, &wakes, |s| s.files.len() == 2))
    };
    make_version_10(&path);
    std::fs::write(&a, edited(HACK_REGULAR)).unwrap();
    std::fs::rename(&online, &offline).unwrap();
    {
        let (library, wakes) = start(roots.clone(), Some(&path));
        let after = wait_for(&library, &wakes, |s| s.files.iter().any(|f| f.key.path == a && f.faces.iter().any(|face| face.id != old)));
        assert!(library.pending_replaced().is_empty());
        assert!(after.face(old).is_some(), "the offline folder keeps its fonts");
    }

    // The index was saved in this version while the folder was offline.
    std::fs::rename(&offline, &online).unwrap();
    let is_read = |key: &FileKey| key.path == b && Stamp::at(&b) == Some(key.stamp);
    let index = cache::read(&path).unwrap();
    assert_eq!(index.files.len(), 2);
    assert!(!index.files.iter().any(|f| is_read(&f.key)), "the file still has to be read");
    let (library, wakes) = start(roots, Some(&path));
    wait_for(&library, &wakes, |s| s.files.iter().any(|f| is_read(&f.key)));
}

#[test]
fn a_font_copied_into_a_watched_folder_appears() {
    let tmp = TempDir::new();
    tmp.write("fonts/Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let (library, wakes) = start(vec![tmp.0.join("fonts")], None);
    let first = wait_for(&library, &wakes, |s| !s.faces.is_empty());
    assert!(!has_hack(&first));

    tmp.write("fonts/more/Hack-Regular.ttf", HACK_REGULAR);
    let later = wait_for(&library, &wakes, has_hack);
    assert!(later.generation > first.generation);
}

#[test]
fn a_face_copied_over_an_emptied_file_replaces_the_old_one() {
    let tmp = TempDir::new();
    let path = tmp.write("fonts/Hack-Regular.ttf", HACK_REGULAR);
    let (library, wakes) = start(vec![tmp.0.join("fonts")], None);
    let old = hack_id(&wait_for(&library, &wakes, has_hack));

    // A slow copy over the file: it is published empty before the new face arrives.
    std::fs::write(&path, b"").unwrap();
    library.rescan();
    wait_for(&library, &wakes, |s| !has_hack(s));
    std::fs::write(&path, edited(HACK_REGULAR)).unwrap();
    library.rescan();
    let new = hack_id(&wait_for(&library, &wakes, has_hack));

    assert_ne!(old, new);
    assert!(library.pending_replaced().contains(&Replaced { old, new }));
}

/// A copy of the font can be in a file that a long scan reads later, also when the app is closed
/// halfway through the scan.
#[test]
fn a_face_counts_as_replaced_only_once_every_file_is_read() {
    for (copy_stays, closed_halfway) in [(true, false), (true, true), (false, false), (false, true)] {
        let case = format!("copy stays {copy_stays}, closed halfway {closed_halfway}");
        let tmp = TempDir::new();
        let changed = tmp.write("fonts/a.ttf", HACK_REGULAR);
        let copy = tmp.write("fonts/b.ttf", HACK_REGULAR);
        let cache = tmp.0.join("cache").join(cache::FILE_NAME);
        // Each batch of files read is published at once, as in a scan that takes long, and the
        // worker waits `pause` after each.
        let start = |pause: Duration| {
            let (send, wakes) = mpsc::channel();
            let wake: Wake = Arc::new(move || {
                let _ = send.send(());
                std::thread::sleep(pause);
            });
            let options = Options { cache: Some(cache.clone()), watch: WatchMode::Poll, publish_every: Duration::ZERO, ..Options::default() };
            (LibraryService::start(vec![tmp.0.join("fonts")], options, wake), wakes)
        };
        let old = {
            let (library, wakes) = start(Duration::ZERO);
            hack_id(&wait_for(&library, &wakes, |s| s.files.len() == 2))
        };

        // While the library is closed, one file gets another version and the other moves or goes.
        std::fs::write(&changed, edited(HACK_REGULAR)).unwrap();
        if copy_stays { std::fs::rename(&copy, tmp.0.join("fonts/c.ttf")) } else { std::fs::remove_file(&copy) }.unwrap();
        // Read after the changed file and before the moved copy, in many batches.
        let between: Vec<PathBuf> = (0..1000).map(|i| tmp.write(&format!("fonts/between-{i:03}.ttf"), b"not a font")).collect();
        if closed_halfway {
            let (library, wakes) = start(Duration::from_secs(1));
            wait_for(&library, &wakes, |s| s.faces.iter().any(|f| f.id != old));
            drop(library);
            let read = cache::read(&cache).expect("shutdown writes the cache").files;
            assert!(!read.iter().any(|f| Some(&f.key.path) == between.last()), "{case}: the scan was cut short");
        }
        let (library, wakes) = start(Duration::ZERO);
        library.rescan();
        wait_for(&library, &wakes, |_| !library.rescanning());

        let after = library.snapshot();
        assert_eq!(after.face(old).is_some(), copy_stays, "{case}");
        let expected = if copy_stays { vec![] } else { vec![Replaced { old, new: hack_id(&after) }] };
        assert_eq!(library.pending_replaced(), expected, "{case}");
    }
}

#[test]
fn a_rescan_runs_until_a_deleted_font_has_left_the_library() {
    let tmp = TempDir::new();
    let path = tmp.write("fonts/sub/Hack-Regular.ttf", HACK_REGULAR);
    tmp.write("fonts/Ubuntu-Light.ttf", UBUNTU_LIGHT);
    // Polled rarely, so only the rescan sees the file go.
    let (send, wakes) = mpsc::channel();
    let wake: Wake = Arc::new(move || {
        let _ = send.send(());
    });
    let options = Options { watch: WatchMode::Poll, poll_every: Duration::from_secs(3600), ..Options::default() };
    let library = LibraryService::start(vec![tmp.0.join("fonts")], options, wake);
    wait_for(&library, &wakes, has_hack);
    assert!(!library.rescanning(), "no rescan runs before one is asked for");

    std::fs::remove_file(&path).unwrap();
    library.rescan();
    assert!(library.rescanning(), "a rescan runs as soon as it is asked for");
    let after = wait_for(&library, &wakes, |_| !library.rescanning());
    assert!(!has_hack(&after), "the deleted font is gone once the rescan ends");
    assert!(!after.faces.is_empty(), "the font still there stays");
}

#[test]
fn a_font_moved_inside_a_library_folder_stays_in_every_snapshot_a_rescan_publishes() {
    let tmp = TempDir::new();
    let path = tmp.write("fonts/a/Hack-Regular.ttf", HACK_REGULAR);
    tmp.write("fonts/Ubuntu-Light.ttf", UBUNTU_LIGHT);
    // The worker waits after each publish until the test has read the snapshot, so the test sees
    // every snapshot published. Polled rarely, so only the rescan sees the move.
    let (send, wakes) = mpsc::channel();
    let (ack, acks) = mpsc::channel::<()>();
    let acks = Mutex::new(acks);
    let wake: Wake = Arc::new(move || {
        let _ = send.send(());
        let _ = acks.lock().unwrap().recv_timeout(Duration::from_secs(20));
    });
    let options = Options { watch: WatchMode::Poll, poll_every: Duration::from_secs(3600), ..Options::default() };
    let library = LibraryService::start(vec![tmp.0.join("fonts")], options, wake);
    let next = || {
        wakes.recv_timeout(Duration::from_secs(20)).expect("the library publishes");
        let snapshot = library.snapshot();
        ack.send(()).unwrap();
        snapshot
    };
    while !has_hack(&next()) {}

    let moved = tmp.0.join("fonts/b/Hack-Moved.ttf");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(&path, &moved).unwrap();
    library.rescan();
    let mut last = library.snapshot();
    while library.rescanning() {
        last = next();
        assert!(has_hack(&last), "the moved font is in each snapshot published while the rescan runs");
    }
    assert!(last.files.iter().any(|f| f.key.path == moved), "the font is listed at its new path");
    drop(ack);
}

#[test]
fn a_folder_inside_another_library_folder_lists_its_fonts_once() {
    let tmp = TempDir::new();
    tmp.write("fonts/sub/Hack-Regular.ttf", HACK_REGULAR);
    let found = craft_font_library::scan::walk(&[tmp.0.join("fonts"), tmp.0.join("fonts").join("sub")], false);
    assert_eq!(found.files.len(), 1, "one file, listed once: {:?}", found.files);
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_round_trips_through_the_cache() {
    use std::os::unix::ffi::OsStrExt;

    use craft_font_library::cache::{Index, PlacedFace};
    use craft_font_library::{FaceId, FileEntry};

    let tmp = TempDir::new();
    let font = Path::new(std::ffi::OsStr::from_bytes(b"/fonts/Hack-\xff.ttf")).to_path_buf();
    let stamp = Stamp { len: 1, modified: Some(2), platform: [3, 4, 5, 6] };
    let index = Index {
        files: vec![FileEntry { key: FileKey { path: font.clone(), stamp }, faces: Vec::new(), analyzed: true, check: None }],
        placed: vec![PlacedFace { path: font, index: 0, postscript_name: None, id: FaceId(7) }],
        ..Index::default()
    };
    let path = tmp.0.join(cache::FILE_NAME);
    cache::write(&path, &index).unwrap();
    assert_eq!(cache::read(&path).unwrap(), index);
}
