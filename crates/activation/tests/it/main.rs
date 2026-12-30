//! Ledger, journal and lock behaviour with the fake backend.

mod service;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use craft_font_activation::fake::Call;
use craft_font_activation::ledger::{BACKUP, LEDGER};
use craft_font_activation::{
    Artifact, Batch, Fake, FileJob, FileState, Journal, JournalError, NewFile, OsError, OsFonts, ReadOnly, Unusable, deactivate_everything,
    sha256_file,
};
use craft_font_library::{FaceId, Stamp};

fn temp_dir(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("craft-activation-{name}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Font files `0..n` in a library folder, each with face `FaceId(i + 1)`.
struct Library {
    files: Vec<PathBuf>,
}

impl Library {
    fn new(root: &Path, n: usize) -> Library {
        let dir = root.join("library");
        std::fs::create_dir_all(&dir).unwrap();
        let files = (0..n)
            .map(|i| {
                let path = dir.join(format!("font-{i}.ttf"));
                std::fs::write(&path, format!("font {i}")).unwrap();
                path
            })
            .collect();
        Library { files }
    }

    fn face(&self, i: usize) -> FaceId {
        FaceId(i as u128 + 1)
    }

    fn new_file(&self, i: usize) -> NewFile {
        let path = self.files[i].clone();
        NewFile {
            job: FileJob { sha256: sha256_file(&path).unwrap(), path: path.clone(), full_names: vec![format!("Font {i}")] },
            stamp: Stamp::at(&path).unwrap(),
            faces: vec![self.face(i)],
            postscript: vec![format!("Font{i}")],
        }
    }

    /// What reconciliation does at start: register every wanted file that isn't active, and
    /// unregister every active file no intent wants.
    fn reconcile(&self, journal: &mut Journal, os: &dyn OsFonts) {
        let ledger = journal.ledger();
        let mut batch = Batch::default();
        for (i, path) in self.files.iter().enumerate() {
            let wanted = ledger.wants(self.face(i));
            let active = ledger.file(path).is_some_and(|f| f.state == FileState::Active);
            if wanted && !active {
                batch.register.push(self.new_file(i));
            } else if active && !wanted {
                batch.unregister.push(path.clone());
            }
        }
        journal.apply(os, batch).unwrap();
    }
}

fn foreign() -> Vec<Artifact> {
    vec![
        Artifact::Session { url: PathBuf::from("/elsewhere/other.ttf") },
        Artifact::Link { link: PathBuf::from("/elsewhere/link.ttf"), target: PathBuf::from("/elsewhere/target.ttf") },
    ]
}

fn ours(registered: &BTreeSet<Artifact>) -> BTreeSet<Artifact> {
    let foreign = foreign();
    registered.iter().filter(|a| !foreign.contains(a)).cloned().collect()
}

fn touched_foreign(calls: &[Call]) -> bool {
    let foreign = foreign();
    calls.iter().any(|c| matches!(c, Call::Unregister(list) if list.iter().any(|a| foreign.contains(a))))
}

fn copy_ledger(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for name in [LEDGER, BACKUP] {
        if from.join(name).exists() {
            std::fs::copy(from.join(name), to.join(name)).unwrap();
        }
    }
}

/// A crash after each journal step and after each system call of a batch that unregisters one
/// file and registers two, then a restart: settle, reconcile. The system ends up holding exactly
/// the wanted files plus what was there before, and nothing foreign is ever unregistered.
#[test]
fn crash_at_every_point_settles_to_the_intents() {
    // Unregister one file and register two: three changes, so crash points 0..=3, and 4 never
    // fires (the run completes).
    for crash in 0..=4 {
        let root = temp_dir("crash");
        let lib = Library::new(&root, 4);
        let data = root.join("activation");
        let os = Fake::with_registered(foreign());
        let mut journal = Journal::open(&data);
        let start = Batch { want: vec![lib.face(0), lib.face(1)], register: vec![lib.new_file(0), lib.new_file(1)], ..Batch::default() };
        journal.apply(&os, start).unwrap();

        let snapshot = root.join("after-crash");
        let system = Arc::new(Mutex::new(None));
        {
            let (data, snapshot, system) = (data.clone(), snapshot.clone(), Arc::clone(&system));
            os.crash_after(crash, move |registered| {
                copy_ledger(&data, &snapshot);
                *system.lock().unwrap() = Some(registered.clone());
            });
        }
        let batch = Batch {
            want: vec![lib.face(2), lib.face(3)],
            unwant: vec![lib.face(0)],
            unregister: vec![lib.files[0].clone()],
            register: vec![lib.new_file(2), lib.new_file(3)],
        };
        let _ = journal.apply(&os, batch);
        assert_eq!(os.crashed(), crash < 4, "crash point {crash}");
        if !os.crashed() {
            copy_ledger(&data, &snapshot);
            *system.lock().unwrap() = Some(os.registered());
        }
        drop(journal);
        // A file being added changes while the app is down: its `adding` entry must not be kept.
        // (A changed `active` file is reconciliation's to find, by its stamp.)
        if os.crashed() {
            std::fs::write(&lib.files[2], "font 2, edited").unwrap();
        }

        let os2 = Fake::with_registered(system.lock().unwrap().take().unwrap());
        let mut restarted = Journal::open(&snapshot);
        assert_eq!(restarted.read_only(), None);
        restarted.settle(&os2).unwrap();

        let ledger = restarted.ledger();
        assert!(ledger.files.iter().all(|f| f.state == FileState::Active), "crash point {crash}: unsettled entries");
        for f in &ledger.files {
            assert!(os2.registered().contains(&f.artifact), "crash point {crash}: {} listed but not registered", f.path.display());
            assert_eq!(sha256_file(&f.path).as_ref(), Some(&f.sha256), "crash point {crash}: {} changed but kept", f.path.display());
        }
        let listed: BTreeSet<Artifact> = ledger.files.iter().map(|f| f.artifact.clone()).collect();
        assert_eq!(ours(&os2.registered()), listed, "crash point {crash}: orphans after settle");

        lib.reconcile(&mut restarted, &os2);
        let wanted: BTreeSet<Artifact> = [1, 2, 3].iter().map(|&i| Artifact::Session { url: lib.files[i].clone() }).collect();
        assert_eq!(ours(&os2.registered()), wanted, "crash point {crash}");
        assert!(foreign().iter().all(|a| os2.registered().contains(a)), "crash point {crash}");
        assert!(!touched_foreign(&os.calls()) && !touched_foreign(&os2.calls()), "crash point {crash}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// A ledger this version can't use is never written over, and nothing reaches the system.
#[test]
fn unusable_ledger_stays_untouched_and_makes_no_calls() {
    type Expected = fn(&ReadOnly) -> bool;
    let cases: [(&[u8], Expected); 2] = [
        (b"{\"version\": 1, \"files\": [", |r| matches!(r, ReadOnly::Ledger(Unusable::Unreadable(_)))),
        (b"{\"version\": 2, \"intents\": [], \"files\": []}", |r| matches!(r, ReadOnly::Ledger(Unusable::Newer(2)))),
    ];
    for (bytes, expected) in cases {
        let root = temp_dir("unusable");
        let lib = Library::new(&root, 1);
        let data = root.join("activation");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join(LEDGER), bytes).unwrap();

        let os = Fake::default();
        let mut journal = Journal::open(&data);
        assert!(journal.read_only().is_some_and(expected), "{:?}", journal.read_only());
        assert!(matches!(journal.settle(&os), Err(JournalError::ReadOnly(_))));
        let batch = Batch { want: vec![lib.face(0)], register: vec![lib.new_file(0)], ..Batch::default() };
        assert!(matches!(journal.apply(&os, batch), Err(JournalError::ReadOnly(_))));
        assert!(matches!(journal.update(|l| l.intents.clear()), Err(JournalError::ReadOnly(_))));
        assert!(!journal.reload_if_changed());

        assert_eq!(os.calls(), Vec::new());
        assert_eq!(std::fs::read(data.join(LEDGER)).unwrap(), bytes);
        assert!(!data.join(BACKUP).exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// A second journal on the same folder can't change anything, and sees the first one's changes
/// once it reads the ledger again.
#[test]
fn second_instance_is_read_only_and_follows_the_first() {
    let root = temp_dir("second");
    let lib = Library::new(&root, 1);
    let data = root.join("activation");
    let first_os = Fake::default();
    let second_os = Fake::default();
    let mut first = Journal::open(&data);
    let mut second = Journal::open(&data);
    assert_eq!(first.read_only(), None);
    assert_eq!(second.read_only(), Some(&ReadOnly::OtherInstance));

    let batch = Batch { want: vec![lib.face(0)], register: vec![lib.new_file(0)], ..Batch::default() };
    assert!(matches!(second.apply(&second_os, batch.clone()), Err(JournalError::ReadOnly(ReadOnly::OtherInstance))));
    assert_eq!(second_os.calls(), Vec::new());

    first.apply(&first_os, batch).unwrap();
    assert!(!second.ledger().wants(lib.face(0)));
    assert!(second.reload_if_changed());
    assert!(second.ledger().wants(lib.face(0)));
    assert!(second.ledger().file(&lib.files[0]).is_some_and(|f| f.state == FileState::Active));
    assert_eq!(second.read_only(), Some(&ReadOnly::OtherInstance));

    // An unusable ledger is the first instance's to deal with: the second one says another
    // instance manages activation, and can't put the backup in place.
    std::fs::write(data.join(LEDGER), b"{").unwrap();
    assert!(second.reload_if_changed());
    assert_eq!(second.read_only(), Some(&ReadOnly::OtherInstance));
    assert!(matches!(second.restore_backup(), Err(JournalError::ReadOnly(_))));
    assert_eq!(std::fs::read(data.join(LEDGER)).unwrap(), b"{");

    drop(first);
    assert!(second.take_over());
    assert!(matches!(second.read_only(), Some(ReadOnly::Ledger(_))));
    second.restore_backup().unwrap();
    assert_eq!(second.read_only(), None);
    let _ = std::fs::remove_dir_all(&root);
}

/// A file that is active already and has a face its record lacks: the record takes the face, and the
/// system is not called.
#[test]
fn an_active_file_registered_with_more_faces_has_them_in_its_record() {
    let root = temp_dir("more-faces");
    let lib = Library::new(&root, 1);
    let data = root.join("activation");
    let os = Fake::default();
    let mut journal = Journal::open(&data);
    journal.apply(&os, Batch { want: vec![lib.face(0)], register: vec![lib.new_file(0)], ..Batch::default() }).unwrap();
    let calls = os.calls().len();

    let mut more = lib.new_file(0);
    more.faces.insert(0, FaceId(9));
    more.postscript.insert(0, String::new());
    let mut fewer = lib.new_file(0);
    (fewer.faces, fewer.postscript) = (Vec::new(), Vec::new());
    for new in [more, fewer] {
        journal.apply(&os, Batch { register: vec![new], ..Batch::default() }).unwrap();
        let file = journal.ledger().file(&lib.files[0]).unwrap();
        assert_eq!((file.faces.clone(), file.postscript.clone()), (vec![FaceId(9), lib.face(0)], vec![String::new(), "Font0".to_owned()]));
    }
    assert_eq!(os.calls().len(), calls);
    let _ = std::fs::remove_dir_all(&root);
}

/// A crash leaves the ledger naming our link under a name someone else's link now has (the system
/// holds that name for another file): finishing the batch and reconciling leave the other link.
#[test]
fn settling_leaves_a_foreign_registration_where_ours_was() {
    let root = temp_dir("foreign-name");
    let lib = Library::new(&root, 1);
    let data = root.join("activation");
    let os = Fake::with_registered(foreign());
    let mut journal = Journal::open(&data);
    let at_crash = Arc::new(Mutex::new(Vec::new()));
    let (seen, ledger) = (Arc::clone(&at_crash), data.join(LEDGER));
    os.crash_after(0, move |_| *seen.lock().unwrap() = std::fs::read(&ledger).unwrap());
    let batch = Batch { want: vec![lib.face(0)], register: vec![lib.new_file(0)], ..Batch::default() };
    let _ = journal.apply(&os, batch);
    drop(journal);

    let Artifact::Link { link, .. } = &foreign()[1] else { panic!("the foreign link") };
    let ours = Artifact::Link { link: link.clone(), target: lib.files[0].clone() };
    let mut value: serde_json::Value = serde_json::from_slice(&at_crash.lock().unwrap()).unwrap();
    assert_eq!(value["files"][0]["state"], "adding");
    value["files"][0]["artifact"] = serde_json::to_value(&ours).unwrap();
    std::fs::write(data.join(LEDGER), serde_json::to_vec(&value).unwrap()).unwrap();

    let os = Fake::with_registered(foreign());
    let mut journal = Journal::open(&data);
    journal.settle(&os).unwrap();
    lib.reconcile(&mut journal, &os);
    assert!(foreign().iter().all(|a| os.registered().contains(a)));
    assert!(!touched_foreign(&os.calls()));
    let _ = std::fs::remove_dir_all(&root);
}

/// A file a crash left half unregistered that the system still won't let go of makes deactivating
/// everything fail.
#[test]
fn deactivating_everything_fails_when_a_crashed_batch_cannot_be_finished() {
    let root = temp_dir("deactivate-unfinished");
    let lib = Library::new(&root, 1);
    let data = root.join("activation");
    let os = Fake::default();
    let mut journal = Journal::open(&data);
    journal.apply(&os, Batch { want: vec![lib.face(0)], register: vec![lib.new_file(0)], ..Batch::default() }).unwrap();
    drop(journal);
    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join(LEDGER)).unwrap()).unwrap();
    value["files"][0]["state"] = "removing".into();
    std::fs::write(data.join(LEDGER), serde_json::to_vec(&value).unwrap()).unwrap();

    os.fail(&lib.files[0], OsError::Failed("in use".into()));
    assert!(deactivate_everything(&data, &os).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

/// A batch too large for one call tells how far it has come, and each file gets its own answer.
#[test]
fn a_large_batch_reports_its_steps_and_keeps_the_file_the_system_holds() {
    let root = temp_dir("large");
    let lib = Library::new(&root, 600);
    let data = root.join("activation");
    let os = Fake::default();
    let mut journal = Journal::open(&data);
    let all: Vec<usize> = (0..lib.files.len()).collect();
    let on = Batch { want: all.iter().map(|&i| lib.face(i)).collect(), register: all.iter().map(|&i| lib.new_file(i)).collect(), ..Batch::default() };
    journal.apply(&os, on).unwrap();
    assert_eq!(os.registered().len(), lib.files.len());

    os.fail(&lib.files[500], OsError::Failed("in use".into()));
    let off = Batch { unwant: all.iter().map(|&i| lib.face(i)).collect(), unregister: lib.files.clone(), ..Batch::default() };
    let mut steps = Vec::new();
    let applied = journal.apply_reporting(&os, off, &mut |step| steps.push(step)).unwrap();
    assert!(steps.len() > 1 && steps.windows(2).all(|pair| pair[0].done < pair[1].done), "each step is further on: {steps:?}");
    assert!(steps.iter().all(|step| !step.activate && step.done < step.total && step.total == lib.files.len()), "{steps:?}");
    let failed: Vec<&PathBuf> = applied.unregistered.iter().filter(|(_, answer)| answer.is_err()).map(|(path, _)| path).collect();
    assert_eq!(failed, [&lib.files[500]]);
    assert_eq!(journal.ledger().files.iter().map(|file| &file.path).collect::<Vec<_>>(), [&lib.files[500]]);
    let _ = std::fs::remove_dir_all(&root);
}

/// Fields a later version adds are written back, and a path that isn't Unicode round-trips.
#[test]
fn ledger_keeps_unknown_fields_and_any_path() {
    let root = temp_dir("fields");
    let lib = Library::new(&root, 1);
    let data = root.join("activation");
    #[cfg(unix)]
    let odd = {
        use std::os::unix::ffi::OsStringExt;
        let mut odd = lib.new_file(0);
        odd.job.path = root.join(std::ffi::OsString::from_vec(b"font-\xff.ttf".to_vec()));
        odd
    };
    #[cfg(not(unix))]
    let odd = lib.new_file(0);
    let odd_path = odd.job.path.clone();
    let os = Fake::default();
    let mut journal = Journal::open(&data);
    journal.apply(&os, Batch { want: vec![lib.face(0)], register: vec![odd], ..Batch::default() }).unwrap();
    drop(journal);

    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join(LEDGER)).unwrap()).unwrap();
    value["later"] = serde_json::json!({"a": 1});
    value["files"][0]["later_file"] = serde_json::json!("kept");
    std::fs::write(data.join(LEDGER), serde_json::to_vec(&value).unwrap()).unwrap();

    let mut journal = Journal::open(&data);
    assert_eq!(journal.read_only(), None);
    assert!(journal.ledger().file(&odd_path).is_some());
    journal.update(|l| l.intents.clear()).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join(LEDGER)).unwrap()).unwrap();
    assert_eq!(saved["later"], value["later"]);
    assert_eq!(saved["files"][0]["later_file"], value["files"][0]["later_file"]);
    assert_eq!(saved["files"][0]["stamp"], value["files"][0]["stamp"]);
    let _ = std::fs::remove_dir_all(&root);
}
