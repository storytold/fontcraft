//! The activation worker with the fake backend. The fonts are the Hack and Ubuntu faces egui ships
//! (`epaint_default_fonts`: Hack under the MIT and Bitstream Vera licences, Ubuntu under the Ubuntu
//! Font Licence), and a variant of Hack edited in the test.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use craft::font_catalog::{Catalog, Os};
use craft_font_activation::conflicts::{Answer, Finding, Places};
use craft_font_activation::fake::Call;
use craft_font_activation::ledger::{BACKUP, LEDGER};
use craft_font_activation::{
    ActivationService, Answers, Artifact, Blocked, Config, FaceState, Fake, Ledger, LedgerStore, OsError, OsFonts as _, ReadOnly, Refused, Request,
    Resolution, Waiting, deactivate_everything, sha256_file,
};
use craft_font_library::{Check, FaceId, FileEntry, Issue, Snapshot, Status, read_file};
use epaint_default_fonts::{EGUI_ICONS, HACK_REGULAR, UBUNTU_LIGHT};

use crate::temp_dir;

const WAIT: Duration = Duration::from_secs(20);

/// A library folder and an installed-fonts folder under one temporary root.
struct Setup {
    root: PathBuf,
    library: PathBuf,
    installed: Vec<PathBuf>,
}

impl Setup {
    fn new(name: &str) -> Setup {
        let root = temp_dir(name);
        let library = root.join("library");
        std::fs::create_dir_all(&library).unwrap();
        Setup { root, library, installed: Vec::new() }
    }

    fn font(&self, name: &str, bytes: &[u8]) -> FileEntry {
        let path = self.library.join(name);
        std::fs::write(&path, bytes).unwrap();
        read_file(&path).unwrap()
    }

    fn install(&mut self, name: &str, bytes: &[u8]) {
        let path = self.root.join("system").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        self.installed.push(path);
    }

    fn snapshot(&self, files: Vec<FileEntry>) -> Arc<Snapshot> {
        Arc::new(Snapshot::build(1, std::slice::from_ref(&self.library), Arc::default(), files.into_iter().map(Arc::new)))
    }

    /// The library's status with the library folder unavailable or not.
    fn status(&self, offline: bool) -> Status {
        Status { progress: None, unavailable: if offline { vec![self.library.clone()] } else { Vec::new() } }
    }

    fn dir(&self) -> PathBuf {
        self.root.join("activation")
    }

    fn ledger(&self) -> Ledger {
        LedgerStore::new(self.dir()).load().unwrap()
    }

    fn start(&self, files: Vec<FileEntry>, os: &Arc<Fake>) -> ActivationService {
        self.start_over(files, os, Catalog::of_files(self.installed.clone()))
    }

    /// [`Setup::start`] with the installed fonts `catalog` lists.
    fn start_over(&self, files: Vec<FileEntry>, os: &Arc<Fake>, catalog: Catalog) -> ActivationService {
        let config = Config {
            dir: self.dir(),
            os: Box::new(Arc::clone(os)),
            catalog,
            places: Places { os: Os::Unix, shipped: Vec::new(), store: None },
            link_dir: None,
            snapshot: self.snapshot(files),
        };
        let service = ActivationService::start(config, Arc::new(|| {}));
        assert!(service.wait_idle(WAIT), "the worker did not start");
        service
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn run(service: &ActivationService, request: Request) {
    service.send(request);
    assert!(service.wait_idle(WAIT), "the worker did not finish");
}

fn session(path: &Path) -> Artifact {
    Artifact::Session { url: path.to_path_buf() }
}

fn registrations(os: &Fake) -> usize {
    os.calls().iter().filter(|c| matches!(c, Call::Register(_))).count()
}

/// `font` with one byte of its `glyf` table changed and the table's checksum updated, as a font
/// editor saves it: a different face with the same names.
fn edited(font: &[u8]) -> Vec<u8> {
    edited_at(font, 2)
}

/// [`edited`] with the byte changed at `1 / part` of the table, so two versions can differ.
fn edited_at(font: &[u8], part: usize) -> Vec<u8> {
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
    let mut font = font.to_vec();
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == b"glyf").unwrap();
    let (offset, len) = (be32(&font, record + 8) as usize, be32(&font, record + 12) as usize);
    font[offset + len / part] ^= 1;
    let mut table = font[offset..offset + len].to_vec();
    table.resize(len.next_multiple_of(4), 0);
    let sum = table.chunks(4).fold(0u32, |sum, w| sum.wrapping_add(be32(w, 0)));
    font[record + 4..record + 8].copy_from_slice(&sum.to_be_bytes());
    font
}

/// `font` with the magic number of its `head` table broken and four bytes added: a damaged file
/// with the same names, and a different length.
fn damaged(font: &[u8]) -> Vec<u8> {
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == b"head").unwrap();
    let offset = u32::from_be_bytes(font[record + 8..record + 12].try_into().unwrap()) as usize;
    let mut font = font.to_vec();
    font[offset + 12] ^= 0xff;
    font.extend([0; 4]);
    font
}

/// Waits until `done` holds for the worker's state.
fn wait_for(service: &ActivationService, done: impl Fn(&craft_font_activation::ActivationState) -> bool) {
    wait_at_most(WAIT, service, done);
}

fn wait_at_most(wait: Duration, service: &ActivationService, done: impl Fn(&craft_font_activation::ActivationState) -> bool) {
    let deadline = std::time::Instant::now() + wait;
    while !done(&service.state()) {
        assert!(std::time::Instant::now() < deadline, "the state never arrived: {:?}", service.state().faces().collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One file with two faces, as a collection has: it stays registered while either is wanted.
#[test]
fn a_shared_file_stays_registered_until_its_last_wanted_face_goes() {
    let setup = Setup::new("svc-shared");
    let mut entry = setup.font("Pair.ttc", HACK_REGULAR);
    let mut second = entry.faces[0].clone();
    second.id = FaceId(u128::MAX - 1);
    second.index = 1;
    second.postscript_name = Some("Hack-Second".into());
    entry.faces.push(second);
    entry.check = Some(Check::Ok);
    let (a, b, path) = (entry.faces[0].id, entry.faces[1].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);

    run(&service, Request::Activate(vec![a]));
    let state = service.state();
    assert_eq!((state.face(a), state.face(b)), (&FaceState::Active, &FaceState::Implied));
    assert!(os.registered().contains(&session(&path)));

    run(&service, Request::Activate(vec![b]));
    assert_eq!(service.state().face(b), &FaceState::Active);
    assert_eq!(registrations(&os), 1, "the file was registered once");

    run(&service, Request::Deactivate(vec![a]));
    let state = service.state();
    assert_eq!((state.face(a), state.face(b)), (&FaceState::Implied, &FaceState::Active));
    assert!(os.registered().contains(&session(&path)));

    run(&service, Request::Deactivate(vec![b]));
    let state = service.state();
    assert_eq!((state.face(a), state.face(b)), (&FaceState::Inactive, &FaceState::Inactive));
    assert!(os.registered().is_empty());
}

/// `entry` with a check that found nothing.
fn sound(mut entry: FileEntry) -> FileEntry {
    entry.check = Some(Check::Ok);
    entry
}

/// `entry`, of one face, as a collection with the face `id` before it.
fn with_first(entry: &FileEntry, id: FaceId) -> FileEntry {
    let mut entry = entry.clone();
    let mut first = entry.faces[0].clone();
    (first.id, first.postscript_name) = (id, Some("First".into()));
    entry.faces[0].index = 1;
    entry.faces.insert(0, first);
    entry
}

/// The content of an active collection changes before the library listed all its faces, while it can
/// be reached or while its folder is unavailable: the active face stays active under its new id.
#[test]
fn an_active_face_stays_active_when_its_changed_file_has_a_face_before_it() {
    for away in [false, true] {
        let setup = Setup::new("svc-changed-first");
        let before = sound(setup.font("Pair.ttc", HACK_REGULAR));
        let old = before.faces[0].id;
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![before.clone()], &os);
        run(&service, Request::Activate(vec![old]));
        if away {
            run(&service, Request::LibraryChanged(setup.snapshot(vec![before]), setup.status(true)));
            assert!(os.registered().is_empty());
        }

        let changed = with_first(&sound(setup.font("Pair.ttc", &edited(HACK_REGULAR))), FaceId(u128::MAX - 2));
        let (first, new) = (changed.faces[0].id, changed.faces[1].id);
        run(&service, Request::LibraryChanged(setup.snapshot(vec![changed]), setup.status(false)));
        let state = service.state();
        assert_eq!((state.face(new), state.face(first)), (&FaceState::Active, &FaceState::Implied), "away: {away}");
        assert!(setup.ledger().wants(new) && !setup.ledger().wants(old));
    }
}

/// A face the library lists only later in an active file, before the one that is active: it shows
/// as the system has it, and can be turned on, without a system call. When the content changes
/// later, the active face stays active under its new id.
#[test]
fn a_face_listed_later_in_an_active_file_joins_its_record() {
    let setup = Setup::new("svc-later-face");
    let before = sound(setup.font("Pair.ttc", HACK_REGULAR));
    let (a, b) = (before.faces[0].id, FaceId(u128::MAX - 1));
    let after = with_first(&before, b);
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![before.clone()], &os);
    run(&service, Request::Activate(vec![a]));
    let record = || setup.ledger().files[0].faces.clone();

    // An entry that isn't of the file as it is, and one of a file that couldn't be read.
    let mut outdated = after.clone();
    outdated.key.stamp.platform[3] = u64::MAX;
    let mut unread = before;
    unread.faces.clear();
    for entry in [outdated, unread] {
        run(&service, Request::LibraryChanged(setup.snapshot(vec![entry]), setup.status(false)));
        assert_eq!(service.state().face(a), &FaceState::Active);
        assert_eq!(record(), [a]);
    }

    run(&service, Request::LibraryChanged(setup.snapshot(vec![after]), setup.status(false)));
    let state = service.state();
    assert_eq!((state.face(a), state.face(b)), (&FaceState::Active, &FaceState::Implied));
    assert_eq!(record(), [b, a]);
    run(&service, Request::Activate(vec![b]));
    assert_eq!(service.state().face(b), &FaceState::Active);
    run(&service, Request::Deactivate(vec![b]));
    assert_eq!(service.state().face(b), &FaceState::Implied);
    assert_eq!(registrations(&os), 1);
    assert!(!os.calls().iter().any(|c| matches!(c, Call::Unregister(_))));

    let changed = with_first(&sound(setup.font("Pair.ttc", &edited(HACK_REGULAR))), FaceId(u128::MAX - 2));
    let new = changed.faces[1].id;
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed]), setup.status(false)));
    assert_eq!(service.state().face(new), &FaceState::Active);
}

#[test]
fn a_deactivation_shows_its_progress_until_its_result_is_out() {
    let setup = Setup::new("svc-progress");
    let entries = [setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT)];
    let faces: Vec<FaceId> = entries.iter().map(|entry| entry.faces[0].id).collect();
    let os = Arc::new(Fake::default());
    let service = setup.start(entries.to_vec(), &os);
    run(&service, Request::Activate(faces.clone()));
    assert_eq!(service.progress(), None);
    assert!(!service.working());

    let slow = os.hold();
    service.send(Request::Deactivate(faces.clone()));
    assert!(service.working(), "a request that waits is work");
    wait_for(&service, |_| service.progress().is_some());
    assert!(service.working(), "and so is one being handled");
    let step = service.progress().expect("under way");
    assert_eq!((step.activate, step.total), (false, faces.len()));
    assert!(faces.iter().all(|&face| *service.state().face(face) == FaceState::Pending), "the fonts wait for the system");
    drop(slow);
    assert!(service.wait_idle(WAIT));
    assert!(!service.working());
    assert_eq!(service.progress(), None);
    assert!(faces.iter().all(|&face| *service.state().face(face) == FaceState::Inactive));
}

#[test]
fn quick_toggles_end_in_the_last_state() {
    let setup = Setup::new("svc-toggle");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let (face, path) = (entry.faces[0].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);

    for request in [Request::Activate(vec![face]), Request::Deactivate(vec![face])].into_iter().cycle().take(7) {
        service.send(request);
    }
    assert!(service.wait_idle(WAIT));
    assert_eq!(service.state().face(face), &FaceState::Active);
    assert_eq!(os.registered(), [session(&path)].into());

    for request in [Request::Deactivate(vec![face]), Request::Activate(vec![face])].into_iter().cycle().take(7) {
        service.send(request);
    }
    assert!(service.wait_idle(WAIT));
    assert_eq!(service.state().face(face), &FaceState::Inactive);
    assert!(os.registered().is_empty());
}

/// A file whose face has the name of a different installed face waits for the user while a clean
/// file of the same request is activated; skipping leaves it inactive, and "activate anyway"
/// registers it and is not asked again.
#[test]
fn a_conflicting_file_waits_for_the_user_and_a_clean_one_goes_ahead() {
    let mut setup = Setup::new("svc-decision");
    setup.install("Hack-Regular.ttf", &edited(HACK_REGULAR));
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let ubuntu = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let (h, u, hack_path) = (hack.faces[0].id, ubuntu.faces[0].id, hack.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack, ubuntu.clone()], &os);

    run(&service, Request::Activate(vec![h, u]));
    let state = service.state();
    assert_eq!(state.face(u), &FaceState::Active);
    assert_eq!(state.face(h), &FaceState::Pending);
    let decision = state.decision.clone().expect("a decision");
    let [finding] = decision.conflicts.faces.as_slice() else { panic!("{decision:?}") };
    assert_eq!((finding.path.as_path(), finding.conflict.question()), (hack_path.as_path(), Some(Answer::Skip)));
    assert_eq!(os.registered(), [session(&ubuntu.key.path)].into());

    // No answer: the default, skip.
    run(&service, Request::Resolve(Answers { decision: decision.id, answers: Vec::new() }));
    let state = service.state();
    assert!(state.decision.is_none());
    assert_eq!(state.face(h), &FaceState::Inactive);
    assert!(!os.registered().contains(&session(&hack_path)));

    run(&service, Request::Activate(vec![h]));
    let decision = service.state().decision.clone().expect("asked again");
    let answer = Resolution::Finding { path: hack_path.clone(), face: h, answer: Answer::ActivateAnyway };
    run(&service, Request::Resolve(Answers { decision: decision.id, answers: vec![answer] }));
    assert_eq!(service.state().face(h), &FaceState::Active);
    assert!(os.registered().contains(&session(&hack_path)));

    run(&service, Request::Deactivate(vec![h]));
    run(&service, Request::Activate(vec![h]));
    let state = service.state();
    assert!(state.decision.is_none(), "the choice is remembered: {:?}", state.decision);
    assert_eq!(state.face(h), &FaceState::Active);
}

/// A file replaced while the user decides is checked again before it is registered: the damaged
/// replacement is refused whatever the answer.
#[test]
fn a_file_replaced_while_its_decision_is_open_is_checked_again() {
    let mut setup = Setup::new("svc-replaced");
    setup.install("Hack-Regular.ttf", &edited(HACK_REGULAR));
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let (h, path) = (hack.faces[0].id, hack.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack], &os);
    run(&service, Request::Activate(vec![h]));
    let decision = service.state().decision.clone().expect("a decision");

    std::fs::write(&path, damaged(HACK_REGULAR)).unwrap();
    let answer = Resolution::Finding { path: path.clone(), face: h, answer: Answer::ActivateAnyway };
    run(&service, Request::Resolve(Answers { decision: decision.id, answers: vec![answer] }));
    assert!(matches!(service.state().face(h), FaceState::Blocked(Blocked::Damaged(_))), "{:?}", service.state().face(h));
    assert_eq!(registrations(&os), 0);
    let ledger = setup.ledger();
    assert!(ledger.files.is_empty() && ledger.intents.is_empty(), "{ledger:?}");
}

/// Two library files with one PostScript name: cancelling the question activates neither.
#[test]
fn a_clash_answered_with_no_pick_activates_none_of_its_files() {
    let setup = Setup::new("svc-clash");
    let first = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let second = setup.font("Hack-Edited.ttf", &edited(HACK_REGULAR));
    let faces = vec![first.faces[0].id, second.faces[0].id];
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![first, second], &os);
    run(&service, Request::Activate(faces.clone()));
    let decision = service.state().decision.clone().expect("a decision");
    let [clash] = decision.conflicts.clashes.as_slice() else { panic!("{decision:?}") };

    let skip = Resolution::Clash { postscript: clash.postscript.clone(), pick: None };
    run(&service, Request::Resolve(Answers { decision: decision.id, answers: vec![skip] }));
    let state = service.state();
    assert!(state.decision.is_none());
    assert!(faces.iter().all(|&f| *state.face(f) == FaceState::Inactive));
    assert_eq!(registrations(&os), 0);
}

/// An activation of a face the library doesn't hold is reported, not dropped.
#[test]
fn a_face_not_in_the_library_is_reported() {
    let setup = Setup::new("svc-not-found");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let face = entry.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);
    run(&service, Request::Activate(vec![face, FaceId(7)]));
    let state = service.state();
    assert_eq!(state.face(face), &FaceState::Active);
    assert_eq!(state.not_found, vec![FaceId(7)]);
}

#[test]
fn a_damaged_file_is_blocked_and_never_registered() {
    let setup = Setup::new("svc-damaged");
    let mut entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    entry.check = Some(Check::Damaged(vec![Issue::BadMagic]));
    let face = entry.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);

    run(&service, Request::Activate(vec![face]));
    assert!(matches!(service.state().face(face), FaceState::Blocked(Blocked::Damaged(_))), "{:?}", service.state().face(face));
    assert_eq!(registrations(&os), 0);
}

#[test]
fn a_read_only_journal_refuses_requests_without_calling_the_system() {
    let setup = Setup::new("svc-read-only");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let face = entry.faces[0].id;
    let data = setup.root.join("activation");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join(LEDGER), b"{\"version\": 1, \"files\": [").unwrap();
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);

    for request in [Request::Activate(vec![face]), Request::Reconcile, Request::DeactivateAll] {
        run(&service, request);
    }
    let state = service.state();
    assert!(matches!(state.refused, Some(Refused::ReadOnly(_))), "{:?}", state.refused);
    assert_eq!(state.face(face), &FaceState::Inactive);
    assert_eq!(os.calls(), Vec::new());
    drop(service);
    assert_eq!(std::fs::read(data.join(LEDGER)).unwrap(), b"{\"version\": 1, \"files\": [");
}

#[test]
fn an_unavailable_folder_withdraws_its_files_until_it_is_back() {
    let setup = Setup::new("svc-offline");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let (face, path) = (entry.faces[0].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry.clone()], &os);
    run(&service, Request::Activate(vec![face]));
    let snapshot = setup.snapshot(vec![entry]);

    run(&service, Request::LibraryChanged(Arc::clone(&snapshot), setup.status(true)));
    assert_eq!(service.state().face(face), &FaceState::Waiting(Waiting::Offline));
    assert!(os.registered().is_empty());
    assert!(setup.ledger().wants(face), "the intent is kept");

    run(&service, Request::LibraryChanged(snapshot, setup.status(false)));
    assert_eq!(service.state().face(face), &FaceState::Active);
    assert_eq!(os.registered(), [session(&path)].into());
}

/// A file that comes back with other content is checked again, and the intent follows its face.
#[test]
fn a_folder_back_with_a_changed_file_has_it_checked_again() {
    let setup = Setup::new("svc-offline-changed");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let (old, path) = (entry.faces[0].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry.clone()], &os);
    run(&service, Request::Activate(vec![old]));
    run(&service, Request::LibraryChanged(setup.snapshot(vec![entry]), setup.status(true)));

    let changed = setup.font("Hack-Regular.ttf", &edited(HACK_REGULAR));
    let new = changed.faces[0].id;
    assert_ne!(new, old);
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed]), setup.status(false)));
    let state = service.state();
    assert_eq!((state.face(old), state.face(new)), (&FaceState::Inactive, &FaceState::Active));
    assert_eq!(os.registered(), [session(&path)].into());
    let ledger = setup.ledger();
    let sha256 = sha256_file(&path).unwrap();
    assert!(ledger.check(&sha256).is_some(), "the new content was checked");
    assert_eq!(ledger.file(&path).map(|f| f.sha256.as_str()), Some(sha256.as_str()));
}

#[test]
fn a_gone_file_gives_way_to_another_copy_of_its_face() {
    let setup = Setup::new("svc-copy");
    let first = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let second = setup.font("Hack-Copy.ttf", HACK_REGULAR);
    let face = first.faces[0].id;
    assert_eq!(second.faces[0].id, face);
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![first.clone(), second.clone()], &os);
    run(&service, Request::Activate(vec![face]));
    let registered: Vec<Artifact> = os.registered().into_iter().collect();
    let [Artifact::Session { url: used }] = registered.as_slice() else { panic!("{registered:?}") };
    let used = used.clone();

    let other = if used == first.key.path { second } else { first };
    std::fs::remove_file(&used).unwrap();
    run(&service, Request::LibraryChanged(setup.snapshot(vec![other.clone()]), setup.status(false)));
    assert_eq!(service.state().face(face), &FaceState::Active);
    assert_eq!(os.registered(), [session(&other.key.path)].into());
}

#[test]
fn a_leaving_file_is_registered_neither_when_asked_for_nor_when_the_system_lost_it() {
    let setup = Setup::new("svc-leaving");
    let first = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let second = setup.font("Hack-Copy.ttf", HACK_REGULAR);
    let only = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let (hack, ubuntu) = (first.faces[0].id, only.faces[0].id);
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![first.clone(), second.clone(), only.clone()], &os);
    let used = |os: &Fake| os.registered().iter().map(|artifact| artifact.file().to_path_buf()).collect::<BTreeSet<PathBuf>>();
    run(&service, Request::Activate(vec![hack]));
    let used_first = used(&os).pop_first().expect("Hack is active");
    let other = if used_first == first.key.path { &second } else { &first };

    run(&service, Request::Leaving(vec![used_first.clone(), only.key.path.clone()]));
    assert!(service.state().leaving().contains(&used_first) && service.state().may_use(&used_first), "a file in use stays registered");
    run(&service, Request::Activate(vec![ubuntu]));
    assert_eq!(used(&os), [used_first.clone()].into(), "a font whose only file is leaving is not activated");
    assert_eq!(service.state().not_found, vec![ubuntu], "and the user hears it");

    os.unregister(&[session(&used_first)]);
    run(&service, Request::Reconcile);
    assert_eq!(used(&os), [other.key.path.clone()].into(), "the font is active from its other copy");

    run(&service, Request::Leaving(Vec::new()));
    run(&service, Request::Activate(vec![ubuntu]));
    assert_eq!(used(&os), [other.key.path.clone(), only.key.path.clone()].into(), "a file that stayed can be activated again");
}

#[test]
fn a_gone_file_without_a_copy_waits_until_its_face_is_forgotten() {
    let setup = Setup::new("svc-missing");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let face = entry.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry.clone()], &os);
    run(&service, Request::Activate(vec![face]));

    std::fs::remove_file(&entry.key.path).unwrap();
    run(&service, Request::LibraryChanged(setup.snapshot(Vec::new()), setup.status(false)));
    assert_eq!(service.state().face(face), &FaceState::Waiting(Waiting::Missing));
    assert!(os.registered().is_empty());
    assert!(setup.ledger().wants(face), "the intent is kept");

    run(&service, Request::ForgetMissing);
    assert_eq!(service.state().face(face), &FaceState::Inactive);
    assert!(!setup.ledger().wants(face));
}

#[test]
fn a_changed_file_that_passes_the_checks_is_registered_under_its_new_face() {
    let setup = Setup::new("svc-changed");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let (old, path) = (entry.faces[0].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);
    run(&service, Request::Activate(vec![old]));

    let changed = setup.font("Hack-Regular.ttf", &edited(HACK_REGULAR));
    let new = changed.faces[0].id;
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed]), setup.status(false)));
    let state = service.state();
    assert_eq!((state.face(old), state.face(new)), (&FaceState::Inactive, &FaceState::Active));
    assert_eq!(os.registered(), [session(&path)].into());
    assert_eq!(setup.ledger().file(&path).map(|f| f.faces.clone()), Some(vec![new]));
}

#[test]
fn a_changed_file_that_fails_the_checks_is_blocked() {
    let setup = Setup::new("svc-changed-damaged");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let (old, path) = (entry.faces[0].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);
    run(&service, Request::Activate(vec![old]));

    let mut changed = setup.font("Hack-Regular.ttf", &edited(HACK_REGULAR));
    changed.check = Some(Check::Damaged(vec![Issue::BadMagic]));
    let new = changed.faces[0].id;
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed]), setup.status(false)));
    let state = service.state();
    assert!(matches!(state.face(old), FaceState::Blocked(Blocked::Damaged(_))), "{:?}", state.face(old));
    assert!(matches!(state.face(new), FaceState::Blocked(Blocked::Damaged(_))), "{:?}", state.face(new));
    assert!(os.registered().is_empty());
    let ledger = setup.ledger();
    assert!(ledger.wants(old) && !ledger.wants(new), "the intent stays with the face asked for: {:?}", ledger.intents);

    // The good file is back: its face is active again.
    let restored = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    run(&service, Request::LibraryChanged(setup.snapshot(vec![restored]), setup.status(false)));
    assert_eq!(service.state().face(old), &FaceState::Active);
    assert_eq!(os.registered(), [session(&path)].into());
}

/// A crash between the journal's first write and its outcome, then a start with what the system
/// held at that moment: the registered file is kept, the other is registered.
#[test]
fn the_start_after_a_crash_restores_every_wanted_face() {
    let setup = Setup::new("svc-crash");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let ubuntu = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let faces = vec![hack.faces[0].id, ubuntu.faces[0].id];
    let files = vec![hack.clone(), ubuntu.clone()];
    let os = Arc::new(Fake::default());
    let service = setup.start(files.clone(), &os);
    let at_crash: Arc<Mutex<(BTreeSet<Artifact>, Vec<u8>)>> = Arc::default();
    let (seen, ledger) = (Arc::clone(&at_crash), setup.dir().join(LEDGER));
    os.crash_after(1, move |registered| *seen.lock().unwrap() = (registered.clone(), std::fs::read(&ledger).unwrap()));
    run(&service, Request::Activate(faces.clone()));
    drop(service);
    assert!(os.crashed());

    let (registered, ledger) = std::mem::take(&mut *at_crash.lock().unwrap());
    assert_eq!(registered.len(), 1);
    std::fs::write(setup.dir().join(LEDGER), ledger).unwrap();
    let os = Arc::new(Fake::with_registered(registered));
    let service = setup.start(files, &os);
    let state = service.state();
    assert!(faces.iter().all(|&f| *state.face(f) == FaceState::Active), "{:?}", state.faces().collect::<Vec<_>>());
    assert_eq!(os.registered(), [session(&hack.key.path), session(&ubuntu.key.path)].into());
    let calls = os.calls();
    let notices: Vec<usize> = (0..calls.len()).filter(|&at| calls[at] == Call::Refresh).collect();
    let last = calls.iter().rposition(|call| matches!(call, Call::Register(_) | Call::Unregister(_)));
    assert_eq!(notices.len(), 1, "the system's programs are told once: {calls:?}");
    assert!(notices.first().copied() > last, "after the last change: {calls:?}");
}

/// macOS forgets session registrations at logout: the next start registers every wanted file again.
#[test]
fn the_start_after_the_system_lost_its_registrations_restores_them() {
    let setup = Setup::new("svc-restore");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let face = hack.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack.clone()], &os);
    run(&service, Request::Activate(vec![face]));
    drop(service);

    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack.clone()], &os);
    assert_eq!(service.state().face(face), &FaceState::Active);
    assert_eq!(os.registered(), [session(&hack.key.path)].into());
}

#[test]
fn a_library_face_installed_in_the_system_shows_as_installed_without_an_activation() {
    let mut setup = Setup::new("svc-installed");
    setup.install("Hack-Regular.ttf", HACK_REGULAR);
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let ubuntu = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let (h, u) = (hack.faces[0].id, ubuntu.faces[0].id);
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack, ubuntu], &os);
    let state = service.state();
    assert_eq!((state.face(h), state.face(u)), (&FaceState::Installed, &FaceState::Inactive));
}

/// A face blocked by its installed copy can be activated once that copy is removed, without a
/// restart: the next check of the installed fonts lets it go.
#[test]
fn a_face_whose_installed_copy_is_removed_can_be_activated() {
    let mut setup = Setup::new("svc-uninstalled");
    setup.install("Hack-Regular.ttf", HACK_REGULAR);
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let h = hack.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack], &os);

    run(&service, Request::Activate(vec![h]));
    run(&service, Request::DeactivateAll);
    assert_eq!(service.state().face(h), &FaceState::Installed);
    assert_eq!(registrations(&os), 0);

    std::fs::remove_file(&setup.installed[0]).unwrap();
    run(&service, Request::CheckInstalled);
    assert_eq!(service.state().face(h), &FaceState::Inactive);
    run(&service, Request::Activate(vec![h]));
    assert_eq!(service.state().face(h), &FaceState::Active);
}

/// A system whose list of installed fonts names every font activation registered beside the
/// installed ones, as CoreText's and the registry's do, and whose scans a test can hold once they
/// have their list.
struct HeldScans {
    /// The next scan waits.
    hold: Arc<AtomicBool>,
    /// A scan has its list and waits.
    listed: Receiver<()>,
    go: Sender<()>,
    /// An installed file, dated anew to make a scan due.
    installed: PathBuf,
    touched: Cell<u64>,
}

impl HeldScans {
    fn over(setup: &mut Setup, os: &Arc<Fake>) -> (HeldScans, Catalog) {
        HeldScans::listing(true, setup, os)
    }

    /// [`HeldScans::over`], and with `ours` off, a system that lists the installed fonts alone.
    fn listing(ours: bool, setup: &mut Setup, os: &Arc<Fake>) -> (HeldScans, Catalog) {
        setup.install("Icons.ttf", EGUI_ICONS);
        let installed = setup.installed.clone();
        let (tell, listed) = channel();
        let (go, gate) = channel::<()>();
        let (os, gate) = (Arc::clone(os), Mutex::new(gate));
        let hold = Arc::new(AtomicBool::new(false));
        let held = Arc::clone(&hold);
        let catalog = Catalog::of_files(Vec::new()).with_lister(Arc::new(move || {
            let registered: Vec<PathBuf> = os.registered().iter().filter(|_| ours).map(|artifact| artifact.file().to_path_buf()).collect();
            if held.swap(false, Ordering::SeqCst) {
                let _ = tell.send(());
                let _ = gate.lock().unwrap().recv_timeout(WAIT);
            }
            installed.iter().cloned().chain(registered).collect()
        }));
        let installed = setup.installed[0].clone();
        (HeldScans { hold, listed, go, installed, touched: Cell::new(0) }, catalog)
    }

    /// Makes a scan due, as a font installed by another program does.
    fn touch(&self) {
        self.touched.set(self.touched.get() + 1);
        let later = SystemTime::now() + Duration::from_secs(3600 * self.touched.get());
        std::fs::File::options().write(true).open(&self.installed).and_then(|file| file.set_modified(later)).unwrap();
    }

    /// Waits until the held scan has its list.
    fn wait_listed(&self) {
        self.listed.recv_timeout(Duration::from_secs(5)).expect("a scan runs");
    }
}

/// What a request during a held scan does to the faces of Hack (0) and Ubuntu (1).
enum During {
    Off(&'static [usize]),
    On(&'static [usize]),
}

/// A scan of the installed fonts lists the fonts activation registered as they were when it
/// began. One that began before activation changed them is never read, or a font deactivated
/// during it would show as installed and could not be activated again.
#[test]
fn a_scan_that_began_before_activation_changed_the_system_s_fonts_is_not_read_but_run_again() {
    use During::{Off, On};
    use FaceState::{Active, Inactive};
    let failed = FaceState::Failed(OsError::Failed("in use".into()));
    // The faces active first, the file the system won't let go, what each scan in turn is held
    // during, and where the faces end.
    type Case<'a> = (&'a str, &'a [usize], Option<usize>, &'a [&'a [During]], [FaceState; 2]);
    let cases: [Case; 7] = [
        ("nothing", &[0, 1], None, &[&[]], [Active, Active]),
        ("a deactivation", &[0, 1], None, &[&[Off(&[0])]], [Inactive, Active]),
        ("two deactivations", &[0, 1], None, &[&[Off(&[0]), Off(&[1])]], [Inactive, Inactive]),
        ("a deactivation during the scan run again too", &[0, 1], None, &[&[Off(&[0])], &[Off(&[1])]], [Inactive, Inactive]),
        ("an activation", &[0], None, &[&[On(&[1])]], [Active, Active]),
        ("a deactivation and an activation", &[0], None, &[&[Off(&[0]), On(&[1])]], [Inactive, Active]),
        ("a deactivation the system refuses, and one it doesn't", &[0, 1], Some(0), &[&[Off(&[0]), Off(&[1])]], [failed, Inactive]),
    ];
    for (name, active, stuck, scans, end) in cases {
        let mut setup = Setup::new("svc-held-scan");
        let files = [setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT)];
        let faces = [files[0].faces[0].id, files[1].faces[0].id];
        let of = |which: &[usize]| which.iter().map(|&i| faces[i]).collect::<Vec<_>>();
        let os = Arc::new(Fake::default());
        let (held, catalog) = HeldScans::over(&mut setup, &os);
        let service = setup.start_over(files.to_vec(), &os, catalog);
        run(&service, Request::Activate(of(active)));
        if let Some(i) = stuck {
            os.fail(&files[i].key.path, OsError::Failed("in use".into()));
        }

        held.hold.store(true, Ordering::SeqCst);
        held.touch();
        service.send(Request::CheckInstalled);
        for (at, requests) in scans.iter().enumerate() {
            held.wait_listed();
            for request in *requests {
                match request {
                    // Shown before the scan ends: a deactivation waits for no scan.
                    Off(which) => {
                        service.send(Request::Deactivate(of(which)));
                        wait_for(&service, |state| of(which).iter().all(|face| *state.face(*face) != FaceState::Pending));
                    }
                    On(which) => service.send(Request::Activate(of(which))),
                }
            }
            held.hold.store(at + 1 < scans.len(), Ordering::SeqCst);
            held.go.send(()).unwrap();
        }
        assert!(service.wait_idle(WAIT), "{name}: the worker did not finish");
        let state = service.state();
        assert_eq!([state.face(faces[0]), state.face(faces[1])], [&end[0], &end[1]], "after {name} during a scan");

        run(&service, Request::Activate(faces.to_vec()));
        let state = service.state();
        assert_eq!([state.face(faces[0]), state.face(faces[1])], [&Active, &Active], "both can be activated after {name} during a scan");
    }
}

/// What happens, in turn, to a library font and the windows. A second window follows the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The window that manages activation turns the font on.
    On,
    /// It turns the font off.
    Off,
    /// A window becomes active after another program changed the installed fonts, and its scan has
    /// its list and waits.
    Begins(usize),
    /// That scan ends.
    Ends(usize),
    /// A window becomes active after another program changed the installed fonts, and is done.
    Looks(usize),
    /// The first window closes, and the app starts again.
    Restarts,
    /// A second window opens.
    Opens,
    /// The first window closes, and the second one takes over.
    Closes,
}

/// A font of ours never shows as installed, and one that is installed always does, whatever the
/// order of scans, activations and windows: a scan is used only if it began after the last change
/// to our registrations, with the ledger as it is then, and every file we registered is ours.
#[test]
fn a_font_of_ours_never_shows_as_installed() {
    use Step::{Begins, Closes, Ends, Looks, Off, On, Opens, Restarts};
    let cases: &[&[Step]] = &[
        &[On, Looks(0), Off, On],
        &[On, Looks(0), Off, Looks(0), On, Looks(0)],
        &[On, Restarts, Off, On],
        &[On, Restarts, Looks(0), Off, Restarts, On],
        &[On, Begins(0), Off, Ends(0), On],
        &[On, Begins(0), Off, On, Ends(0), Looks(0)],
        &[Begins(0), On, Ends(0), Looks(0), Off],
        &[On, Restarts, Begins(0), Off, Ends(0), Restarts, On],
        &[Opens, On, Looks(1), Off, Looks(1)],
        &[On, Opens, Off, Looks(1), On, Looks(1)],
        &[Opens, Begins(1), On, Ends(1), Looks(1), Off],
        &[On, Opens, Begins(1), Off, Ends(1)],
        &[On, Opens, Looks(1), Closes, Off, On],
    ];
    for (steps, web, lists_ours) in
        cases.iter().flat_map(|steps| [(*steps, false, true), (*steps, true, true), (*steps, false, false), (*steps, true, false)])
    {
        let mut setup = Setup::new("svc-ours");
        setup.install("Ubuntu-Light.ttf", UBUNTU_LIGHT);
        let hack = if web { setup.font("Hack-Regular.woff", &woff(HACK_REGULAR)) } else { setup.font("Hack-Regular.ttf", HACK_REGULAR) };
        let ubuntu = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
        let (h, u) = (hack.faces[0].id, ubuntu.faces[0].id);
        let files = vec![hack, ubuntu];
        let os = Arc::new(Fake::default());
        let mut open = || {
            let (held, catalog) = HeldScans::listing(lists_ours, &mut setup, &os);
            let service = setup.start_over(files.clone(), &os, catalog);
            Some((held, service))
        };
        let mut windows = [open(), None];
        let (mut manager, mut on, mut scanning) = (0, false, None);
        for (at, &step) in steps.iter().enumerate() {
            let name = format!("web font {web}, the system lists ours {lists_ours}, step {at} of {steps:?}");
            let window = |i: usize| windows[i].as_ref().expect("the window is open");
            let expected = |on: bool| if on { FaceState::Active } else { FaceState::Inactive };
            // The window whose state is known to be up to date after the step.
            let mut seen = Some(manager);
            match step {
                On | Off => {
                    on = step == On;
                    let service = &window(manager).1;
                    service.send(if on { Request::Activate(vec![h]) } else { Request::Deactivate(vec![h]) });
                    if scanning != Some(manager) {
                        assert!(service.wait_idle(WAIT), "{name}: the worker did not finish");
                    } else if on {
                        // An activation waits for the scan.
                        seen = None;
                    } else {
                        wait_for(service, |state| *state.face(h) != FaceState::Pending);
                    }
                }
                Begins(i) => {
                    let (held, service) = window(i);
                    held.hold.store(true, Ordering::SeqCst);
                    held.touch();
                    service.send(Request::CheckInstalled);
                    held.wait_listed();
                    scanning = Some(i);
                    seen = None;
                }
                Ends(i) => {
                    let (held, service) = window(i);
                    held.go.send(()).unwrap();
                    assert!(service.wait_idle(WAIT), "{name}: the worker did not finish");
                    scanning = None;
                    seen = Some(i);
                }
                Looks(i) => {
                    let (held, service) = window(i);
                    held.touch();
                    run(service, Request::CheckInstalled);
                    seen = Some(i);
                }
                Restarts => {
                    windows[0] = None;
                    windows[0] = open();
                }
                Opens => {
                    windows[1] = open();
                    seen = Some(1);
                }
                Closes => {
                    windows[0] = None;
                    manager = 1;
                    wait_for(&windows[1].as_ref().expect("the window is open").1, |state| state.refused.is_none());
                    seen = Some(1);
                }
            }
            for (i, (_, service)) in windows.iter().enumerate().filter_map(|(i, window)| Some((i, window.as_ref()?))) {
                let state = service.state();
                assert_ne!(state.face(h), &FaceState::Installed, "{name}: window {i} takes our font for an installed one");
                assert_eq!(state.face(u), &FaceState::Installed, "{name}: window {i} knows the installed font");
                if seen == Some(i) {
                    assert_eq!(state.face(h), &expected(on), "{name}: window {i}");
                }
            }
        }
        let service = &windows[manager].as_ref().expect("the window is open").1;
        for (request, end) in [(Request::Deactivate(vec![h]), FaceState::Inactive), (Request::Activate(vec![h]), FaceState::Active)] {
            run(service, request);
            assert_eq!(service.state().face(h), &end, "the font can still be turned off and on after {steps:?}, web font {web}");
        }
    }
}

/// A ledger that can't be read tells no font of ours from an installed one. Once it is restored, a
/// font of ours is active and an installed one installed, in the window that restored it and in one
/// that follows it, though the system lists the same fonts as before.
#[test]
fn fonts_of_ours_and_installed_ones_are_told_apart_once_an_unreadable_ledger_is_restored() {
    for followed in [false, true] {
        let mut setup = Setup::new("svc-restored");
        setup.install("Ubuntu-Light.ttf", UBUNTU_LIGHT);
        let files = vec![setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT)];
        let (h, u) = (files[0].faces[0].id, files[1].faces[0].id);
        let (os, ledger) = (Arc::new(Fake::default()), setup.dir().join(LEDGER));
        let mut open = || {
            let (_held, catalog) = HeldScans::over(&mut setup, &os);
            setup.start_over(files.clone(), &os, catalog)
        };
        let service = open();
        run(&service, Request::Activate(vec![h]));
        drop(service);

        std::fs::write(&ledger, b"{").unwrap();
        let service = open();
        let second = followed.then(&mut open);
        assert!(matches!(service.state().refused, Some(Refused::ReadOnly(_))));
        for window in [Some(&service), second.as_ref()].into_iter().flatten() {
            assert_ne!(window.state().face(h), &FaceState::Installed, "nothing tells whose font it is, followed: {followed}");
        }
        for request in [Request::RestoreBackup, Request::CheckInstalled] {
            let what = format!("after {request:?}, followed: {followed}");
            run(&service, request);
            let state = service.state();
            assert_eq!([state.face(h), state.face(u)], [&FaceState::Active, &FaceState::Installed], "{what}");
        }
        if let Some(second) = second {
            wait_for(&second, |state| [state.face(h), state.face(u)] == [&FaceState::Active, &FaceState::Installed]);
        }
    }
}

/// A wanted font whose file can't be reached is noted at a change of the library without waiting
/// for a scan of the installed fonts.
#[test]
fn a_library_change_waits_for_no_scan_over_a_font_whose_file_is_out_of_reach() {
    // Whether its folder is unavailable, whether the library lists it and whether its file is on disk.
    let cases = [
        ("offline", true, true, true, Waiting::Offline),
        ("saved again, then deleted", false, true, false, Waiting::Missing),
        ("not in the library", false, false, false, Waiting::Missing),
    ];
    for (name, offline, listed, on_disk, waiting) in cases {
        let mut setup = Setup::new("svc-out-of-reach");
        let mut hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
        let h = hack.faces[0].id;
        let os = Arc::new(Fake::default());
        let (held, catalog) = HeldScans::over(&mut setup, &os);
        let service = setup.start_over(vec![hack.clone()], &os, catalog);
        run(&service, Request::Activate(vec![h]));
        if !on_disk {
            // The library lists the file as it was saved last: an entry that still is the one the
            // font was registered by would stand for the file.
            let later = SystemTime::now() + Duration::from_secs(3600);
            std::fs::File::options().write(true).open(&hack.key.path).and_then(|file| file.set_modified(later)).unwrap();
            hack = read_file(&hack.key.path).unwrap();
            std::fs::remove_file(&hack.key.path).unwrap();
        }

        held.hold.store(true, Ordering::SeqCst);
        held.touch();
        let snapshot = setup.snapshot(if listed { vec![hack] } else { Vec::new() });
        service.send(Request::LibraryChanged(snapshot, setup.status(offline)));
        held.wait_listed();
        wait_at_most(Duration::from_secs(5), &service, |state| *state.face(h) == FaceState::Waiting(waiting));
        held.go.send(()).unwrap();
        assert!(service.wait_idle(WAIT), "{name}: the worker did not finish");
        assert_eq!(service.state().face(h), &FaceState::Waiting(waiting), "{name}: once the scan ended");
        assert!(setup.ledger().wants(h), "{name}: the intent is kept");
    }
}

/// A deactivation shows before the scan that checking the files still waiting for an answer needs.
#[test]
fn a_deactivation_shows_before_the_files_left_in_a_question_are_checked_again() {
    let mut setup = Setup::new("svc-off-asks");
    setup.install("Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let mut files = [
        setup.font("Hack-Regular.ttf", HACK_REGULAR),
        setup.font("Hack-Edited.ttf", &edited(HACK_REGULAR)),
        setup.font("Ubuntu-Edited.ttf", &edited(UBUNTU_LIGHT)),
    ];
    files[2].check = Some(Check::Ok);
    let [active, asked, left] = [0, 1, 2].map(|i: usize| files[i].faces[0].id);
    let os = Arc::new(Fake::default());
    let (held, catalog) = HeldScans::over(&mut setup, &os);
    let service = setup.start_over(files.to_vec(), &os, catalog);
    run(&service, Request::Activate(vec![active]));
    run(&service, Request::Activate(vec![asked, left]));
    assert_eq!([asked, left].map(|face| service.state().face(face).clone()), [FaceState::Pending, FaceState::Pending], "both wait for an answer");

    held.hold.store(true, Ordering::SeqCst);
    service.send(Request::Deactivate(vec![active, asked]));
    held.wait_listed();
    wait_at_most(Duration::from_secs(5), &service, |state| [active, asked].iter().all(|face| *state.face(*face) == FaceState::Inactive));
    held.go.send(()).unwrap();
    assert!(service.wait_idle(WAIT), "the worker did not finish");
    let state = service.state();
    assert_eq!(state.face(left), &FaceState::Pending);
    let questions = &state.decision.as_ref().expect("the other question stays open").conflicts.faces;
    assert!(questions.iter().all(|finding| finding.face == left), "{questions:?}");
}

/// #185: a font turned off while its changed file waits for an answer, or was refused, stays off
/// once the file is restored, also when the file changed while its folder was unavailable. One asked
/// for from a copy is not that file's, so it stays wanted.
#[test]
fn a_font_turned_off_while_its_changed_file_waits_stays_off_once_the_file_is_restored() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Off {
        New,
        Old,
        Folder,
        Everything,
    }
    for (refused, away) in [(false, false), (false, true), (true, false), (true, true)] {
        for (off, from_copy) in [(Off::New, false), (Off::Old, false), (Off::Folder, false), (Off::Everything, false), (Off::New, true)] {
            let name = format!("{off:?} turned off, refused: {refused}, changed while away: {away}, asked for from a copy: {from_copy}");
            let mut setup = Setup::new("svc-off-changed");
            setup.install("Hack-Regular.ttf", HACK_REGULAR);
            let version = edited(HACK_REGULAR);
            let entry = setup.font("Hack-Library.ttf", &version);
            let listed = entry.clone();
            let (old, path) = (entry.faces[0].id, entry.key.path.clone());
            let os = Arc::new(Fake::default());
            let service = setup.start(vec![entry], &os);
            let change = |files| run(&service, Request::LibraryChanged(setup.snapshot(files), setup.status(false)));
            let answer_all = || {
                let decision = service.state().decision.clone().expect("a decision");
                let anyway = |f: &Finding| Resolution::Finding { path: f.path.clone(), face: f.face, answer: Answer::ActivateAnyway };
                let answers = decision.conflicts.faces.iter().map(anyway).collect();
                run(&service, Request::Resolve(Answers { decision: decision.id, answers }));
            };
            run(&service, Request::Activate(vec![old]));
            answer_all();
            assert_eq!(os.registered(), [session(&path)].into(), "{name}");

            if away {
                run(&service, Request::LibraryChanged(setup.snapshot(vec![listed]), setup.status(true)));
                assert_eq!(service.state().face(old), &FaceState::Waiting(Waiting::Offline), "{name}");
            }
            let mut changed = setup.font("Hack-Library.ttf", &edited_at(HACK_REGULAR, 3));
            if refused {
                changed.check = Some(Check::Damaged(vec![Issue::BadMagic]));
            }
            let new = changed.faces[0].id;
            change(vec![changed.clone()]);
            let state = service.state().face(new).clone();
            assert!(if refused { matches!(state, FaceState::Blocked(_)) } else { state == FaceState::Pending }, "{name}: {state:?}");
            // Its earlier face has no file in the library now, but the changed file is there and waits.
            let state = service.state().face(old).clone();
            assert!(if refused { matches!(state, FaceState::Blocked(_)) } else { state == FaceState::Pending }, "{name}: {state:?}");
            let copy = setup.library.join("Copy.ttf");
            let mut others = Vec::new();
            if from_copy {
                others.push(setup.font("Copy.ttf", &version));
                change([vec![changed], others.clone()].concat());
                run(&service, Request::ActivateFrom(vec![(old, Some(copy.clone()))]));
            }

            run(
                &service,
                match off {
                    Off::New => Request::Deactivate(vec![new]),
                    Off::Old => Request::Deactivate(vec![old]),
                    Off::Folder => Request::DeactivateFolder(setup.library.clone()),
                    Off::Everything => Request::DeactivateAll,
                },
            );
            assert_eq!(service.state().wanted_in(&setup.library).is_empty(), !from_copy, "{name}");
            if off == Off::New || !refused {
                assert_eq!(service.state().face(new), &FaceState::Inactive, "{name}");
            }
            change([vec![setup.font("Hack-Library.ttf", &version)], others].concat());
            let registered: BTreeSet<Artifact> = if from_copy { [session(&copy)].into() } else { BTreeSet::new() };
            assert_eq!(os.registered(), registered, "{name}");
            assert_eq!(setup.ledger().wants(old), from_copy, "{name}");
        }
    }
}

/// #185: a file that changes again after a check refused it stands for the font with the face it
/// holds now, so turning that one off keeps the font off once the file is restored.
#[test]
fn a_font_turned_off_after_its_refused_file_changed_again_stays_off_once_the_file_is_restored() {
    let setup = Setup::new("svc-off-changed-twice");
    let version = edited(HACK_REGULAR);
    let entry = setup.font("Hack-Library.ttf", &version);
    let old = entry.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);
    let change = |file| run(&service, Request::LibraryChanged(setup.snapshot(vec![file]), setup.status(false)));
    run(&service, Request::Activate(vec![old]));

    let mut refused = setup.font("Hack-Library.ttf", &edited_at(HACK_REGULAR, 3));
    refused.check = Some(Check::Damaged(vec![Issue::BadMagic]));
    let first = refused.faces[0].id;
    change(refused);
    assert_eq!(service.state().wanted_in(&setup.library), vec![first]);

    let again = setup.font("Hack-Library.ttf", &edited_at(HACK_REGULAR, 4));
    let second = again.faces[0].id;
    assert_ne!(first, second);
    change(again);
    assert_eq!(service.state().wanted_in(&setup.library), vec![second]);
    run(&service, Request::Activate(vec![second]));
    assert_eq!(service.state().face(second), &FaceState::Active);

    run(&service, Request::Deactivate(vec![second]));
    change(setup.font("Hack-Library.ttf", &version));
    assert_eq!(os.registered(), BTreeSet::new());
    assert!(!setup.ledger().wants(old));
}

/// #185: turning off a changed file that waits, or its folder, leaves alone the copy of its earlier
/// font asked for from another folder, whether that copy waits for an answer or for its folder, and
/// also with one more copy in the folder turned off, which the library lists first.
#[test]
fn turning_off_a_changed_file_keeps_the_copy_asked_for_from_another_folder() {
    for (offline, whole_folder, one_more) in
        [(false, false, false), (false, true, false), (false, true, true), (true, false, false), (true, true, false)]
    {
        let name = format!("offline: {offline}, whole folder: {whole_folder}, one more copy: {one_more}");
        let mut setup = Setup::new("svc-off-other-folder");
        let version = edited(HACK_REGULAR);
        let entry = setup.font("Hack-Library.ttf", &version);
        let old = entry.faces[0].id;
        let other = setup.root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let copy = other.join("Copy.ttf");
        std::fs::write(&copy, &version).unwrap();
        let copied = read_file(&copy).unwrap();
        setup.installed.push(setup.root.join("system").join("Hack-Regular.ttf"));
        let service = setup.start(vec![entry, copied.clone()], &Arc::new(Fake::default()));
        run(&service, Request::Activate(vec![old]));
        assert_eq!(service.state().face(old), &FaceState::Active, "{name}");

        // The same font is installed only now, so both files have a question to answer.
        setup.install("Hack-Regular.ttf", HACK_REGULAR);
        run(&service, Request::CheckInstalled);
        let changed = setup.font("Hack-Library.ttf", &edited_at(HACK_REGULAR, 3));
        let new = changed.faces[0].id;
        let status = Status { progress: None, unavailable: if offline { vec![other] } else { Vec::new() } };
        let mut files = vec![changed, copied];
        if one_more {
            files.insert(0, setup.font("A-Copy.ttf", &version));
        }
        let snapshot = setup.snapshot(files);
        let listed_first = snapshot.preferred(snapshot.face(old).unwrap()).unwrap().0.key.path.clone();
        assert_eq!(listed_first.starts_with(&setup.library), one_more, "{name}");
        run(&service, Request::LibraryChanged(snapshot, status));
        run(&service, Request::ActivateFrom(vec![(old, Some(copy.clone()))]));
        assert_eq!(service.state().face(new), &FaceState::Pending, "{name}");
        let waits = if offline { FaceState::Waiting(Waiting::Offline) } else { FaceState::Pending };
        assert_eq!(service.state().face(old), &waits, "{name}");

        assert_eq!(service.state().wanted_in(&setup.library), vec![new], "{name}");
        assert_eq!(service.state().wanted_in(copy.parent().unwrap()), vec![old], "{name}");
        run(&service, if whole_folder { Request::DeactivateFolder(setup.library.clone()) } else { Request::Deactivate(vec![new]) });
        assert_eq!(service.state().face(new), &FaceState::Inactive, "{name}");
        assert_eq!(service.state().face(old), &waits, "{name}");
        assert!(setup.ledger().wants(old), "{name}");
    }
}

/// #185: a copy asked for from another folder while both folders are unavailable replaces the wait
/// for the changed file, so turning off the new version when that file returns leaves the copy wanted.
#[test]
fn a_copy_asked_for_while_both_folders_are_away_stays_wanted_when_the_changed_file_returns_first() {
    let mut setup = Setup::new("svc-off-asked-away");
    let version = edited(HACK_REGULAR);
    let entry = setup.font("Hack-Library.ttf", &version);
    let old = entry.faces[0].id;
    let other = setup.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let copy = other.join("Copy.ttf");
    std::fs::write(&copy, &version).unwrap();
    let copied = read_file(&copy).unwrap();
    setup.installed.push(setup.root.join("system").join("Hack-Regular.ttf"));
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry.clone(), copied.clone()], &os);
    run(&service, Request::Activate(vec![old]));
    assert_eq!(service.state().face(old), &FaceState::Active);

    // The same font is installed only now, so both files have a question to answer.
    setup.install("Hack-Regular.ttf", HACK_REGULAR);
    run(&service, Request::CheckInstalled);
    let away = Status { progress: None, unavailable: vec![setup.library.clone(), other.clone()] };
    run(&service, Request::LibraryChanged(setup.snapshot(vec![entry, copied.clone()]), away));
    run(&service, Request::ActivateFrom(vec![(old, Some(copy.clone()))]));
    assert_eq!(service.state().face(old), &FaceState::Waiting(Waiting::Offline));

    let changed = setup.font("Hack-Library.ttf", &edited_at(HACK_REGULAR, 3));
    let new = changed.faces[0].id;
    let only_other = Status { progress: None, unavailable: vec![other] };
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed.clone(), copied.clone()]), only_other));
    assert_eq!(service.state().face(old), &FaceState::Waiting(Waiting::Offline));
    assert_ne!(service.state().face(new), &FaceState::Pending);
    run(&service, Request::Deactivate(vec![new]));
    assert!(setup.ledger().wants(old));

    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed, copied]), setup.status(false)));
    assert!(setup.ledger().wants(old));
    assert_eq!(service.state().face(old), &FaceState::Pending);
}

/// #185: a refused change whose new version is asked for while its folder is unavailable counts as
/// one font for that folder, and turning the folder off gives up both faces.
#[test]
fn a_refused_change_whose_new_version_waits_for_its_folder_counts_once() {
    let setup = Setup::new("svc-off-refused-away");
    let entry = setup.font("Hack-Library.ttf", &edited(HACK_REGULAR));
    let old = entry.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);
    run(&service, Request::Activate(vec![old]));

    let mut changed = setup.font("Hack-Library.ttf", &edited_at(HACK_REGULAR, 3));
    changed.check = Some(Check::Damaged(vec![Issue::BadMagic]));
    let new = changed.faces[0].id;
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed.clone()]), setup.status(false)));
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed]), setup.status(true)));
    run(&service, Request::Activate(vec![new]));
    assert_eq!(service.state().face(new), &FaceState::Waiting(Waiting::Offline));
    assert_eq!(service.state().wanted_in(&setup.library), vec![new]);

    run(&service, Request::DeactivateFolder(setup.library.clone()));
    assert!(!setup.ledger().wants(old));
    assert!(!setup.ledger().wants(new));
}

/// #185: turning off the folder of a changed file that was refused leaves alone the same new font
/// that is active from another folder, or waits for it.
#[test]
fn turning_off_a_folder_keeps_the_new_font_asked_for_from_another() {
    for offline in [false, true] {
        let setup = Setup::new("svc-off-refused-elsewhere");
        let entry = setup.font("Hack-Library.ttf", &edited(HACK_REGULAR));
        let old = entry.faces[0].id;
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![entry], &os);
        run(&service, Request::Activate(vec![old]));

        let version = edited_at(HACK_REGULAR, 3);
        let mut changed = setup.font("Hack-Library.ttf", &version);
        changed.check = Some(Check::Damaged(vec![Issue::BadMagic]));
        let new = changed.faces[0].id;
        run(&service, Request::LibraryChanged(setup.snapshot(vec![changed.clone()]), setup.status(false)));
        assert_eq!(service.state().wanted_in(&setup.library), vec![new]);

        let other = setup.root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let copy = other.join("Copy.ttf");
        std::fs::write(&copy, &version).unwrap();
        // The copy comes first of the font's files.
        let roots = [other.clone(), setup.library.clone()];
        let snapshot = Arc::new(Snapshot::build(1, &roots, Arc::default(), [read_file(&copy).unwrap(), changed].map(Arc::new)));
        let unavailable = if offline { vec![setup.library.clone(), other] } else { Vec::new() };
        run(&service, Request::LibraryChanged(snapshot, Status { progress: None, unavailable }));
        run(&service, Request::ActivateFrom(vec![(new, Some(copy.clone()))]));
        let (state, registered) = if offline { (FaceState::Waiting(Waiting::Offline), None) } else { (FaceState::Active, Some(session(&copy))) };
        assert_eq!(service.state().face(new), &state);

        run(&service, Request::DeactivateFolder(setup.library.clone()));
        assert_eq!(service.state().face(new), &state, "offline: {offline}");
        assert_eq!(os.registered(), registered.into_iter().collect(), "offline: {offline}");
        assert_eq!((setup.ledger().wants(old), setup.ledger().wants(new)), (false, true), "offline: {offline}");
    }
}

/// #185: turning off a changed file that was refused leaves alone the copy of its earlier font that
/// is active from another folder, also while the system keeps the changed file active.
#[test]
fn turning_off_a_changed_file_the_system_keeps_active_leaves_the_copy_active() {
    for whole_folder in [false, true] {
        let setup = Setup::new("svc-off-kept-active");
        let version = edited(HACK_REGULAR);
        let entry = setup.font("Hack-Library.ttf", &version);
        let (old, path) = (entry.faces[0].id, entry.key.path.clone());
        let other = setup.root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let copy = other.join("Copy.ttf");
        std::fs::write(&copy, &version).unwrap();
        let copied = read_file(&copy).unwrap();
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![entry, copied.clone()], &os);
        run(&service, Request::Activate(vec![old]));
        os.fail(&path, OsError::Failed("in use".into()));
        run(&service, Request::ActivateFrom(vec![(old, Some(copy.clone()))]));
        assert_eq!(os.registered(), [session(&path), session(&copy)].into(), "the system keeps the first file");

        let mut changed = setup.font("Hack-Library.ttf", &edited_at(HACK_REGULAR, 3));
        changed.check = Some(Check::Damaged(vec![Issue::BadMagic]));
        let new = changed.faces[0].id;
        run(&service, Request::LibraryChanged(setup.snapshot(vec![changed, copied]), setup.status(false)));
        assert_eq!(service.state().wanted_in(&setup.library), vec![new], "the changed font counts once");
        assert_eq!(service.state().wanted_in(&other), vec![old]);
        run(&service, if whole_folder { Request::DeactivateFolder(setup.library.clone()) } else { Request::Deactivate(vec![new]) });
        assert!(os.registered().contains(&session(&copy)), "whole folder: {whole_folder}");
        assert!(setup.ledger().wants(old), "whole folder: {whole_folder}");
    }
}

/// Quitting doesn't wait for a scan that hangs, though an activation does.
#[test]
fn quitting_while_an_activation_waits_for_a_scan_deactivates_every_font() {
    let mut setup = Setup::new("svc-quit-scan");
    let files = [setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT)];
    let faces = [files[0].faces[0].id, files[1].faces[0].id];
    let os = Arc::new(Fake::default());
    let (held, catalog) = HeldScans::over(&mut setup, &os);
    let service = setup.start_over(files.to_vec(), &os, catalog);
    run(&service, Request::Activate(vec![faces[0]]));

    held.hold.store(true, Ordering::SeqCst);
    held.touch();
    service.send(Request::CheckInstalled);
    held.wait_listed();
    service.send(Request::Activate(vec![faces[1]]));
    // Long enough for the worker to take the activation and wait.
    std::thread::sleep(Duration::from_millis(300));
    assert!(service.quit(true), "every font is deactivated in time");
    assert!(os.registered().is_empty());
    let _ = held.go.send(());
}

/// While a folder of installed fonts keeps changing, a check scans it once.
#[test]
fn a_folder_that_changes_during_its_scans_is_scanned_once_for_each_check() {
    let mut setup = Setup::new("svc-busy-folder");
    setup.install("Icons.ttf", EGUI_ICONS);
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let (installed, scans) = (setup.installed.clone(), Arc::new(AtomicUsize::new(0)));
    let counted = Arc::clone(&scans);
    let catalog = Catalog::of_files(Vec::new()).with_lister(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        installed.clone()
    }));
    let service = setup.start_over(vec![hack], &Arc::new(Fake::default()), catalog);
    let change = |n: u64| {
        let later = SystemTime::now() + Duration::from_secs(3600 * n);
        std::fs::File::options().write(true).open(&setup.installed[0]).and_then(|file| file.set_modified(later)).unwrap();
    };

    let before = scans.load(Ordering::SeqCst);
    change(1);
    service.send(Request::CheckInstalled);
    for n in 2..80 {
        change(n);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(service.wait_idle(WAIT), "the scans end");
    assert_eq!(scans.load(Ordering::SeqCst) - before, 1);
}

/// A scan that fails is over: nothing waits for it, and the next check scans again.
#[test]
fn a_scan_of_the_installed_fonts_that_panics_leaves_the_next_check_to_scan() {
    let mut setup = Setup::new("svc-scan-panics");
    setup.install("Hack-Regular.ttf", HACK_REGULAR);
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let h = hack.faces[0].id;
    let (installed, fail) = (setup.installed.clone(), Arc::new(AtomicBool::new(false)));
    let failing = Arc::clone(&fail);
    let catalog = Catalog::of_files(Vec::new()).with_lister(Arc::new(move || {
        assert!(!failing.swap(false, Ordering::SeqCst), "the scan fails");
        installed.clone()
    }));
    let service = setup.start_over(vec![hack], &Arc::new(Fake::default()), catalog);
    assert_eq!(service.state().face(h), &FaceState::Installed);

    std::fs::remove_file(&setup.installed[0]).unwrap();
    fail.store(true, Ordering::SeqCst);
    service.send(Request::CheckInstalled);
    assert!(service.wait_idle(Duration::from_secs(5)), "nothing waits for the scan that failed");
    assert!(!fail.load(Ordering::SeqCst), "the scan ran");
    run(&service, Request::CheckInstalled);
    assert_eq!(service.state().face(h), &FaceState::Inactive);
}

/// A face asked for from a file ends active from it, or stays as it was when that file can't be
/// used: never off where it was active.
#[test]
fn a_face_changes_over_to_the_file_asked_for_or_stays_as_it_was() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum File {
        Good,
        Gone,
        /// Another font by now.
        Rewritten,
        Damaged,
        /// The system refuses it.
        Refused,
        /// This system can't register such a file.
        Unsupported,
        /// On its way to the trash.
        Leaving,
        /// Good, while the file the face is active from holds another face the user wants.
        Shared,
    }
    let failed = OsError::Failed("no".into());
    let blocked = Blocked::Damaged(vec![Issue::BadMagic]);
    // The file, whether the face is active from the first one, and then: whether it ends active
    // from the file asked for, its state, and whether the file counts as gone.
    let cases = [
        (File::Good, true, true, FaceState::Active, false),
        (File::Good, false, true, FaceState::Active, false),
        (File::Gone, true, false, FaceState::Active, false),
        (File::Gone, false, false, FaceState::Inactive, true),
        (File::Rewritten, true, false, FaceState::Active, false),
        (File::Rewritten, false, false, FaceState::Inactive, true),
        (File::Damaged, true, false, FaceState::Active, false),
        (File::Damaged, false, false, FaceState::Blocked(blocked), false),
        (File::Refused, true, false, FaceState::Active, false),
        (File::Refused, false, false, FaceState::Failed(failed.clone()), false),
        (File::Unsupported, true, false, FaceState::Active, false),
        (File::Unsupported, false, false, FaceState::Unsupported("no".into()), false),
        (File::Leaving, true, false, FaceState::Active, false),
        (File::Leaving, false, false, FaceState::Inactive, true),
        (File::Shared, true, false, FaceState::Active, false),
    ];
    for (file, active, moved, end, gone) in cases {
        let name = format!("{file:?}, active before: {active}");
        let setup = Setup::new("svc-change-over");
        let mut first = setup.font("Hack-Regular.ttf", HACK_REGULAR);
        let mut asked = setup.font("Copy.ttf", HACK_REGULAR);
        let h = first.faces[0].id;
        let mut faces = vec![h];
        if file == File::Shared {
            let mut second = first.faces[0].clone();
            (second.id, second.index, second.postscript_name) = (FaceId(u128::MAX - 1), 1, Some("Hack-Second".into()));
            faces.push(second.id);
            first.faces.push(second);
            first.check = Some(Check::Ok);
        }
        if file == File::Damaged {
            asked.check = Some(Check::Damaged(vec![Issue::BadMagic]));
        }
        let paths = [first.key.path.clone(), asked.key.path.clone()];
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![first, asked], &os);
        if active {
            run(&service, Request::ActivateFrom(faces.iter().map(|&face| (face, Some(paths[0].clone()))).collect()));
            assert_eq!(os.registered(), [session(&paths[0])].into(), "{name}: the first file is active");
        }
        match file {
            File::Gone => std::fs::remove_file(&paths[1]).unwrap(),
            File::Rewritten => std::fs::write(&paths[1], UBUNTU_LIGHT).unwrap(),
            File::Refused => os.fail(&paths[1], failed.clone()),
            File::Unsupported => os.fail(&paths[1], OsError::Unsupported("no".into())),
            File::Leaving => run(&service, Request::Leaving(vec![paths[1].clone()])),
            File::Good | File::Damaged | File::Shared => {}
        }

        run(&service, Request::ActivateFrom(vec![(h, Some(paths[1].clone()))]));
        let state = service.state();
        assert_eq!((state.face(h), state.file_gone(h)), (&end, gone), "{name}");
        let expected: BTreeSet<Artifact> = match (moved, active) {
            (true, _) => [session(&paths[1])].into(),
            (false, true) => [session(&paths[0])].into(),
            (false, false) => BTreeSet::new(),
        };
        assert_eq!(os.registered(), expected, "{name}");
        if moved || active {
            assert_eq!(state.file(h), Some(paths[usize::from(moved)].as_path()), "{name}");
        }

        run(&service, Request::Deactivate(faces));
        assert_eq!(service.state().face(h), &FaceState::Inactive, "{name}: nothing is left of it");
        assert!(os.registered().is_empty(), "{name}");
    }
}

/// Faces asked for together are registered in one batch, those with a file named and those without.
#[test]
fn faces_asked_for_together_are_registered_together() {
    let setup = Setup::new("svc-together");
    let files = [setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT)];
    let (h, u) = (files[0].faces[0].id, files[1].faces[0].id);
    let os = Arc::new(Fake::default());
    let service = setup.start(files.to_vec(), &os);
    run(&service, Request::ActivateFrom(vec![(h, Some(files[0].key.path.clone())), (u, None)]));
    assert_eq!(registrations(&os), 1, "{:?}", os.calls());
    assert_eq!(os.registered(), [session(&files[0].key.path), session(&files[1].key.path)].into());
}

/// The app dies before, during or after the system calls that change a face over to another file:
/// the next start has it active, from one of the two.
#[test]
fn a_crash_while_a_face_changes_over_leaves_it_active_from_one_file() {
    // The library lists the shorter path first: the file asked for, or the other one.
    for (crash, asked) in (0..=2).flat_map(|crash| [(crash, "Copy.ttf"), (crash, "Hack-Regular-Copy.ttf")]) {
        let setup = Setup::new("svc-change-over-crash");
        let (first, asked) = (setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font(asked, HACK_REGULAR));
        let h = first.faces[0].id;
        let paths = [first.key.path.clone(), asked.key.path.clone()];
        let files = vec![first, asked];
        let os = Arc::new(Fake::default());
        let service = setup.start(files.clone(), &os);
        run(&service, Request::ActivateFrom(vec![(h, Some(paths[0].clone()))]));
        let at_crash: Arc<Mutex<(BTreeSet<Artifact>, Vec<u8>)>> = Arc::default();
        let (seen, ledger) = (Arc::clone(&at_crash), setup.dir().join(LEDGER));
        os.crash_after(crash, move |registered| *seen.lock().unwrap() = (registered.clone(), std::fs::read(&ledger).unwrap()));
        run(&service, Request::ActivateFrom(vec![(h, Some(paths[1].clone()))]));
        drop(service);
        assert!(os.crashed(), "crash point {crash}");

        let (registered, ledger) = std::mem::take(&mut *at_crash.lock().unwrap());
        std::fs::write(setup.dir().join(LEDGER), ledger).unwrap();
        let os = Arc::new(Fake::with_registered(registered));
        let service = setup.start(files, &os);
        assert_eq!(service.state().face(h), &FaceState::Active, "crash point {crash}");
        let registered = os.registered();
        assert_eq!(registered.len(), 1, "crash point {crash}: {registered:?}");
        assert!(paths.iter().any(|path| registered.contains(&session(path))), "crash point {crash}: {registered:?}");
    }
}

/// The app closes while an activation waits for a scan of the installed fonts: the activation is
/// finished once the scan ends, for a face that is off and for one that changes over to another file.
#[test]
fn closing_while_an_activation_waits_for_a_scan_finishes_it() {
    for active in [false, true] {
        let mut setup = Setup::new("svc-close-scan");
        let files = vec![setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Copy.ttf", HACK_REGULAR)];
        let h = files[0].faces[0].id;
        let paths = [files[0].key.path.clone(), files[1].key.path.clone()];
        let os = Arc::new(Fake::default());
        let (held, catalog) = HeldScans::over(&mut setup, &os);
        let service = setup.start_over(files.clone(), &os, catalog);
        if active {
            run(&service, Request::ActivateFrom(vec![(h, Some(paths[0].clone()))]));
        }

        held.hold.store(true, Ordering::SeqCst);
        held.touch();
        service.send(Request::CheckInstalled);
        held.wait_listed();
        service.send(Request::ActivateFrom(vec![(h, Some(paths[1].clone()))]));
        std::thread::sleep(Duration::from_millis(300));
        let go = held.go.clone();
        let scan_ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let _ = go.send(());
        });
        drop(service);
        scan_ends.join().unwrap();
        assert!(setup.ledger().wants(h), "active before: {active}");
        assert_eq!(os.registered(), [session(&paths[1])].into(), "active before: {active}");
        let service = setup.start(files, &os);
        assert_eq!(service.state().face(h), &FaceState::Active, "active before: {active}");
    }
}

/// A face asked for from a folder that is away waits for it, and is not taken for one whose file is
/// gone. With a copy of it that can be reached, it is active from that.
#[test]
fn a_face_asked_for_from_a_folder_that_is_away_is_active_from_another_copy_or_waits() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Other {
        None,
        Inactive,
        Active,
    }
    // Whether the library has said that the folder is away.
    for (said, other) in [(true, Other::None), (false, Other::None), (true, Other::Inactive), (true, Other::Active)] {
        let name = format!("said: {said}, the other copy: {other:?}");
        let setup = Setup::new("svc-asked-offline");
        // With one copy the library's only folder is away; else the folder in it that holds the one asked for.
        let folder = if other == Other::None { setup.library.clone() } else { setup.library.join("B") };
        std::fs::create_dir_all(setup.library.join("B")).unwrap();
        let mut files = vec![setup.font("B/Hack-Regular.ttf", HACK_REGULAR)];
        let (h, path) = (files[0].faces[0].id, files[0].key.path.clone());
        if other != Other::None {
            files.push(setup.font("Hack-Regular-Copy.ttf", HACK_REGULAR));
        }
        let copy = files.get(1).map(|entry| entry.key.path.clone());
        let os = Arc::new(Fake::default());
        let service = setup.start(files.clone(), &os);
        if other == Other::Active {
            run(&service, Request::ActivateFrom(vec![(h, copy.clone())]));
        }
        let away = setup.root.join("away");
        if said {
            let status = Status { progress: None, unavailable: vec![folder.clone()] };
            run(&service, Request::LibraryChanged(setup.snapshot(files.clone()), status));
        } else {
            std::fs::rename(&folder, &away).unwrap();
        }

        let end = if copy.is_some() { FaceState::Active } else { FaceState::Waiting(Waiting::Offline) };
        for again in [false, true] {
            run(&service, Request::ActivateFrom(vec![(h, Some(path.clone()))]));
            let state = service.state();
            assert_eq!((state.face(h), state.file_gone(h)), (&end, false), "{name}, again: {again}");
            assert_eq!(os.registered(), copy.iter().map(|path| session(path)).collect(), "{name}, again: {again}");
        }

        if !said {
            std::fs::rename(&away, &folder).unwrap();
        }
        run(&service, Request::LibraryChanged(setup.snapshot(files), setup.status(false)));
        assert_eq!(service.state().face(h), &FaceState::Active, "{name}: once the folder is back");
        assert_eq!(os.registered(), [session(copy.as_ref().unwrap_or(&path))].into(), "{name}: once the folder is back");
    }
}

/// A face changes over to a file that is registered already, for another face, unless that file is
/// leaving: its other file goes.
#[test]
fn a_face_changes_over_to_a_file_registered_for_another_face() {
    for leaving in [false, true] {
        let setup = Setup::new("svc-asked-registered");
        let first = setup.font("Hack-Regular.ttf", HACK_REGULAR);
        let mut pair = setup.font("Pair.ttc", HACK_REGULAR);
        let mut second = pair.faces[0].clone();
        (second.id, second.index, second.postscript_name) = (FaceId(u128::MAX - 1), 1, Some("Hack-Second".into()));
        let (h, z) = (first.faces[0].id, second.id);
        pair.faces.push(second);
        pair.check = Some(Check::Ok);
        let paths = [first.key.path.clone(), pair.key.path.clone()];
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![first, pair], &os);
        run(&service, Request::ActivateFrom(vec![(h, Some(paths[0].clone()))]));
        run(&service, Request::ActivateFrom(vec![(z, Some(paths[1].clone()))]));
        assert_eq!(os.registered(), [session(&paths[0]), session(&paths[1])].into());
        if leaving {
            run(&service, Request::Leaving(vec![paths[1].clone()]));
        }

        run(&service, Request::ActivateFrom(vec![(h, Some(paths[1].clone()))]));
        let state = service.state();
        assert_eq!([state.face(h), state.face(z)], [&FaceState::Active, &FaceState::Active], "leaving: {leaving}");
        if leaving {
            assert_eq!(os.registered(), [session(&paths[0]), session(&paths[1])].into(), "nothing gives way to a file that leaves");
        } else {
            assert_eq!(os.registered(), [session(&paths[1])].into());
            assert_eq!(state.file(h), Some(paths[1].as_path()));
        }
    }
}

/// Hack and Ubuntu active from a file each, and an open question about `Pair.ttc`, a file Hack was
/// asked for from: it holds a second face, whose name Ubuntu has.
struct OpenQuestion {
    os: Arc<Fake>,
    service: ActivationService,
    hack: FaceId,
    ubuntu: FaceId,
    /// The files Hack and Ubuntu are active from.
    active: [PathBuf; 2],
    pair: PathBuf,
    /// Answers the question with Use This, which turns Ubuntu off.
    use_pair: Answers,
}

impl OpenQuestion {
    /// Asks it over a library that lists `more` too.
    fn over(setup: &Setup, more: Vec<FileEntry>) -> OpenQuestion {
        let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
        let ubuntu = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
        let mut pair = setup.font("Pair.ttc", HACK_REGULAR);
        let mut second = pair.faces[0].clone();
        (second.id, second.index, second.postscript_name) = (FaceId(u128::MAX - 1), 1, ubuntu.faces[0].postscript_name.clone());
        pair.faces.push(second);
        pair.check = Some(Check::Ok);
        let (h, u) = (hack.faces[0].id, ubuntu.faces[0].id);
        let [hack_path, ubuntu_path, pair_path] = [&hack, &ubuntu, &pair].map(|entry| entry.key.path.clone());
        let os = Arc::new(Fake::default());
        let mut files = vec![hack, ubuntu, pair];
        files.extend(more);
        let service = setup.start(files, &os);
        run(&service, Request::ActivateFrom(vec![(h, Some(hack_path.clone())), (u, None)]));
        assert_eq!(os.registered(), [session(&hack_path), session(&ubuntu_path)].into());

        run(&service, Request::ActivateFrom(vec![(h, Some(pair_path.clone()))]));
        let decision = service.state().decision.clone().expect("a decision");
        assert_eq!(service.state().face(h), &FaceState::Pending);
        let use_this = |finding: &Finding| Resolution::Finding { path: finding.path.clone(), face: finding.face, answer: Answer::UseThis };
        let use_pair = Answers { decision: decision.id, answers: decision.conflicts.faces.iter().map(use_this).collect() };
        OpenQuestion { os, service, hack: h, ubuntu: u, active: [hack_path, ubuntu_path], pair: pair_path, use_pair }
    }
}

/// A face waiting for an answer about the file asked for stays active from the one it has, and
/// changes over, or not, as the user answers.
#[test]
fn a_face_stays_active_while_its_other_file_waits_for_an_answer() {
    for pick_new in [false, true] {
        let setup = Setup::new("svc-change-over-asks");
        let OpenQuestion { os, service, hack, active, pair, mut use_pair, .. } = OpenQuestion::over(&setup, Vec::new());
        let before: BTreeSet<Artifact> = active.iter().map(|path| session(path)).collect();
        assert_eq!(os.registered(), before, "both stay active until the answer");
        // Asking again without a file keeps the one asked for.
        run(&service, Request::Activate(vec![hack]));
        assert!(service.state().decision.is_some(), "the question stays open");

        if !pick_new {
            use_pair.answers.clear();
        }
        run(&service, Request::Resolve(use_pair));
        assert_eq!(service.state().face(hack), &FaceState::Active, "picked the new file: {pick_new}");
        let after = if pick_new { [session(&pair)].into() } else { before };
        assert_eq!(os.registered(), after, "picked the new file: {pick_new}");
    }
}

/// The active font the user gives up for another one stays active, and wanted, when the other one's
/// file can't be registered, however that one was asked for; also after the app starts again.
#[test]
fn a_font_stays_active_when_the_file_picked_over_it_can_t_be_used() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Asked {
        Activate,
        ActivateFrom,
        /// An active file that is saved with another face beside its own.
        Changed,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum File {
        Refused,
        Unsupported,
        Deleted,
        /// Saved once more while the question is open: it is asked about again.
        SavedAgain,
    }
    let cases = [
        (Asked::Activate, File::Refused),
        (Asked::Activate, File::Unsupported),
        (Asked::Activate, File::Deleted),
        (Asked::Activate, File::SavedAgain),
        (Asked::ActivateFrom, File::Refused),
        (Asked::ActivateFrom, File::Unsupported),
        (Asked::ActivateFrom, File::Deleted),
        (Asked::ActivateFrom, File::SavedAgain),
        (Asked::Changed, File::Refused),
        (Asked::Changed, File::Unsupported),
        (Asked::Changed, File::Deleted),
    ];
    for (asked, file) in cases {
        let name = format!("{asked:?}, {file:?}");
        let setup = Setup::new("svc-picked-unusable");
        let old = setup.font("Hack-Regular.ttf", HACK_REGULAR);
        let mut new = setup.font("Copy.ttf", &if asked == Asked::Changed { UBUNTU_LIGHT.to_vec() } else { edited(HACK_REGULAR) });
        let (h, n) = (old.faces[0].id, new.faces[0].id);
        let paths = [old.key.path.clone(), new.key.path.clone()];
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![old.clone(), new.clone()], &os);
        run(&service, Request::Activate(vec![h]));
        match asked {
            Asked::Activate => run(&service, Request::Activate(vec![n])),
            Asked::ActivateFrom => run(&service, Request::ActivateFrom(vec![(n, Some(paths[1].clone()))])),
            Asked::Changed => {
                run(&service, Request::Activate(vec![n]));
                new = setup.font("Copy.ttf", &edited(UBUNTU_LIGHT));
                let mut second = new.faces[0].clone();
                (second.id, second.index, second.postscript_name) = (FaceId(u128::MAX - 1), 1, old.faces[0].postscript_name.clone());
                new.faces.push(second);
                new.check = Some(Check::Ok);
                run(&service, Request::LibraryChanged(setup.snapshot(vec![old.clone(), new.clone()]), setup.status(false)));
            }
        }
        let decision = service.state().decision.clone().expect("a decision");
        let use_this = |f: &Finding| Resolution::Finding { path: f.path.clone(), face: f.face, answer: Answer::UseThis };
        let answers = Answers { decision: decision.id, answers: decision.conflicts.faces.iter().map(use_this).collect() };
        match file {
            File::Refused => os.fail(&paths[1], OsError::Failed("no".into())),
            File::Unsupported => os.fail(&paths[1], OsError::Unsupported("no".into())),
            File::Deleted => std::fs::remove_file(&paths[1]).unwrap(),
            File::SavedAgain => {
                let later = SystemTime::now() + Duration::from_secs(3600);
                std::fs::File::options().write(true).open(&paths[1]).and_then(|file| file.set_modified(later)).unwrap();
            }
        }

        run(&service, Request::Resolve(answers));
        assert_eq!(os.registered(), [session(&paths[0])].into(), "{name}");
        assert_eq!(service.state().face(h), &FaceState::Active, "{name}");
        assert_eq!(service.state().decision.is_some(), file == File::SavedAgain, "{name}: whether the user is asked again");
        drop(service);
        let service = setup.start(vec![old, new], &os);
        assert_eq!(os.registered(), [session(&paths[0])].into(), "{name}: at the next start");
        assert_eq!(service.state().face(h), &FaceState::Active, "{name}: at the next start");
    }
}

/// A file picked over one font, and asked for in place of another font's file, can't be registered:
/// both fonts stay active.
#[test]
fn both_fonts_stay_active_when_the_file_that_takes_their_place_can_t_be_registered() {
    for deleted in [false, true] {
        let setup = Setup::new("svc-use-this-refused");
        let OpenQuestion { os, service, hack, ubuntu, active, pair, use_pair } = OpenQuestion::over(&setup, Vec::new());
        if deleted {
            std::fs::remove_file(&pair).unwrap();
        } else {
            os.fail(&pair, OsError::Failed("no".into()));
        }
        run(&service, Request::Resolve(use_pair));
        let state = service.state();
        assert_eq!([state.face(hack), state.face(ubuntu)], [&FaceState::Active, &FaceState::Active], "deleted: {deleted}");
        let both: BTreeSet<Artifact> = active.iter().map(|path| session(path)).collect();
        assert_eq!(os.registered(), both, "deleted: {deleted}");
    }
}

/// Two files are picked over one active file and the system refuses one of them: the old file stays
/// given up, as the other one took its place.
#[test]
fn a_file_stays_given_up_once_one_of_the_files_picked_over_it_is_registered() {
    let setup = Setup::new("svc-two-picked");
    let mut pair = setup.font("Pair.ttc", HACK_REGULAR);
    let mut second = pair.faces[0].clone();
    (second.id, second.index, second.postscript_name) = (FaceId(u128::MAX - 1), 1, Some("Hack-Second".into()));
    pair.faces.push(second);
    pair.check = Some(Check::Ok);
    let first = setup.font("First.ttf", &edited(HACK_REGULAR));
    let mut other = setup.font("Second.ttf", UBUNTU_LIGHT);
    other.faces[0].postscript_name = Some("Hack-Second".into());
    let old = [pair.faces[0].id, pair.faces[1].id];
    let new = [first.faces[0].id, other.faces[0].id];
    let paths = [first.key.path.clone(), other.key.path.clone()];
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![pair, first, other], &os);
    run(&service, Request::Activate(old.to_vec()));
    run(&service, Request::Activate(new.to_vec()));
    let decision = service.state().decision.clone().expect("a decision");
    let use_this = |f: &Finding| Resolution::Finding { path: f.path.clone(), face: f.face, answer: Answer::UseThis };
    let answers = Answers { decision: decision.id, answers: decision.conflicts.faces.iter().map(use_this).collect() };
    os.fail(&paths[0], OsError::Failed("no".into()));
    run(&service, Request::Resolve(answers));
    assert_eq!(os.registered(), [session(&paths[1])].into());
    let state = service.state();
    assert!(matches!(state.face(new[0]), FaceState::Failed(_)), "{:?}", state.face(new[0]));
    assert_eq!(state.face(new[1]), &FaceState::Active);
}

/// A file goes to the trash while the question about it is open. No font is turned off for it,
/// whether the user picks it or the question goes away with the font it was about.
#[test]
fn nothing_gives_way_to_a_file_that_leaves_while_the_question_about_it_is_open() {
    for picked in [true, false] {
        let setup = Setup::new("svc-leaving-asks");
        let icons = setup.font("Icons.ttf", EGUI_ICONS);
        let (icons_face, icons_path) = (icons.faces[0].id, icons.key.path.clone());
        let OpenQuestion { os, service, hack, ubuntu, active, pair, use_pair } = OpenQuestion::over(&setup, vec![icons]);
        run(&service, Request::Leaving(vec![pair]));
        let expected: BTreeSet<Artifact> = if picked {
            run(&service, Request::Resolve(use_pair));
            active.iter().map(|path| session(path)).collect()
        } else {
            run(&service, Request::Deactivate(vec![ubuntu]));
            // The files that wait are checked again with the next one.
            run(&service, Request::Activate(vec![icons_face]));
            [session(&active[0]), session(&icons_path)].into()
        };
        assert_eq!(service.state().face(hack), &FaceState::Active, "picked: {picked}");
        assert!(service.state().decision.is_none(), "picked: {picked}");
        assert_eq!(os.registered(), expected, "picked: {picked}");
        let hack_file = session(&active[0]);
        let let_go = os.calls().iter().any(|call| matches!(call, Call::Unregister(files) if files.contains(&hack_file)));
        assert!(!let_go, "Hack was never turned off, picked: {picked}");
    }
}

/// The system refuses the file a face changes over to while the one it came from goes to the
/// trash: that one is not registered again.
#[test]
fn a_file_that_leaves_is_not_put_back_when_the_system_refuses_the_other_one() {
    let setup = Setup::new("svc-leaving-put-back");
    let files = vec![setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Copy.ttf", HACK_REGULAR)];
    let h = files[0].faces[0].id;
    let paths = [files[0].key.path.clone(), files[1].key.path.clone()];
    let os = Arc::new(Fake::default());
    let service = setup.start(files, &os);
    run(&service, Request::ActivateFrom(vec![(h, Some(paths[0].clone()))]));
    run(&service, Request::Leaving(vec![paths[0].clone()]));

    let failed = OsError::Failed("no".into());
    os.fail(&paths[1], failed.clone());
    run(&service, Request::ActivateFrom(vec![(h, Some(paths[1].clone()))]));
    assert_eq!(os.registered(), BTreeSet::new());
    assert_eq!(service.state().face(h), &FaceState::Failed(failed));
}

/// The content of an active file on its way to the trash changes: its face stays active, from
/// another copy.
#[test]
fn a_face_whose_leaving_file_changed_is_activated_from_its_other_copy() {
    let setup = Setup::new("svc-leaving-changed");
    let files = vec![setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Copy.ttf", HACK_REGULAR)];
    let h = files[0].faces[0].id;
    let paths = [files[0].key.path.clone(), files[1].key.path.clone()];
    let copy = files[1].clone();
    let os = Arc::new(Fake::default());
    let service = setup.start(files, &os);
    run(&service, Request::ActivateFrom(vec![(h, Some(paths[0].clone()))]));
    run(&service, Request::Leaving(vec![paths[0].clone()]));

    let changed = setup.font("Hack-Regular.ttf", &edited(HACK_REGULAR));
    run(&service, Request::LibraryChanged(setup.snapshot(vec![changed, copy]), setup.status(false)));
    assert_eq!(service.state().face(h), &FaceState::Active);
    assert_eq!(os.registered(), [session(&paths[1])].into());
}

/// Removing a library folder deactivates the faces whose files are in it.
#[test]
fn the_faces_of_a_folder_can_be_counted_and_deactivated() {
    let setup = Setup::new("svc-folder");
    let entry = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let face = entry.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);
    run(&service, Request::Activate(vec![face]));
    assert_eq!(service.state().wanted_in(&setup.library), vec![face]);
    assert!(service.state().wanted_in(&setup.root.join("elsewhere")).is_empty());

    run(&service, Request::DeactivateFolder(setup.library.clone()));
    assert_eq!(service.state().face(face), &FaceState::Inactive);
    assert!(os.registered().is_empty());
}

/// What an uninstaller runs while the app is closed.
#[test]
fn deactivating_everything_without_the_app_unregisters_every_file() {
    let setup = Setup::new("svc-headless");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let ubuntu = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let faces = vec![hack.faces[0].id, ubuntu.faces[0].id];
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack, ubuntu], &os);
    run(&service, Request::Activate(faces));
    assert_eq!(os.registered().len(), 2);
    assert!(deactivate_everything(setup.dir(), &*os).is_err(), "the running app manages activation");
    drop(service);

    assert_eq!(deactivate_everything(setup.dir(), &*os), Ok(2));
    assert!(os.registered().is_empty());
    let ledger = setup.ledger();
    assert!(ledger.intents.is_empty() && ledger.files.is_empty());
}

/// Quitting with "deactivate all" deactivates every font, and a second window, which doesn't manage
/// activation, says it could not. The second window follows the first one's changes, and takes
/// activation over once the first is gone.
#[test]
fn a_second_window_follows_the_first_and_takes_over_once_it_quits() {
    let setup = Setup::new("svc-second");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let ubuntu = setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT);
    let (h, u) = (hack.faces[0].id, ubuntu.faces[0].id);
    let files = vec![hack.clone(), ubuntu];
    let os = Arc::new(Fake::default());
    let first = setup.start(files.clone(), &os);
    let second_os = Arc::new(Fake::default());
    let second = setup.start(files.clone(), &second_os);
    assert_eq!(second.state().refused, Some(Refused::ReadOnly(ReadOnly::OtherInstance)));

    run(&first, Request::Activate(vec![h]));
    wait_for(&second, |state| *state.face(h) == FaceState::Active);
    assert!(!second.quit(true), "the second window can't deactivate anything");
    drop(second);

    let second = setup.start(files.clone(), &second_os);
    drop(first);
    wait_for(&second, |state| state.refused.is_none() && *state.face(h) == FaceState::Active);
    assert_eq!(second_os.registered(), [session(&hack.key.path)].into());
    run(&second, Request::Activate(vec![u]));

    assert!(second.quit(true));
    assert!(second_os.registered().is_empty());
    let ledger = setup.ledger();
    assert!(ledger.intents.is_empty() && ledger.files.is_empty(), "{ledger:?}");
}

/// The fake backend whose notice to the system's programs waits until the test lets it go, as
/// Windows' `WM_FONTCHANGE` waits on every window slow to answer; it notes whether it was let go
/// or gave up waiting.
struct SlowNotice {
    os: Arc<Fake>,
    go: Mutex<std::sync::mpsc::Receiver<()>>,
    waited_out: Arc<std::sync::atomic::AtomicBool>,
    /// A notice has begun.
    began: Arc<AtomicBool>,
}

impl craft_font_activation::OsFonts for SlowNotice {
    fn artifact(&self, job: &craft_font_activation::FileJob) -> Result<Artifact, craft_font_activation::OsError> {
        self.os.artifact(job)
    }
    fn register(&self, jobs: &[craft_font_activation::FileJob]) -> Vec<Result<Artifact, craft_font_activation::OsError>> {
        self.os.register(jobs)
    }
    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), craft_font_activation::OsError>> {
        self.os.unregister(artifacts)
    }
    fn is_registered(&self, artifact: &Artifact) -> bool {
        self.os.is_registered(artifact)
    }
    fn refresh(&self) {
        self.began.store(true, Ordering::SeqCst);
        if self.go.lock().unwrap().recv_timeout(Duration::from_secs(5)).is_err() {
            self.waited_out.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.os.refresh();
    }
    fn check_supported(&self) -> Result<(), String> {
        self.os.check_supported()
    }
}

/// A deactivation shows as soon as its files are unregistered: the system's programs are told the
/// fonts changed after that, however long they take to answer.
#[test]
fn a_deactivation_shows_before_the_system_s_programs_are_told() {
    let setup = Setup::new("svc-notice");
    let mut hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    hack.check = Some(Check::Ok);
    let h = hack.faces[0].id;
    let (go, gate) = std::sync::mpsc::channel();
    let waited_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let os = SlowNotice { os: Arc::new(Fake::default()), go: Mutex::new(gate), waited_out: Arc::clone(&waited_out), began: Arc::default() };
    let config = Config {
        dir: setup.dir(),
        os: Box::new(os),
        catalog: Catalog::of_files(Vec::new()),
        places: Places { os: Os::Unix, shipped: Vec::new(), store: None },
        link_dir: None,
        snapshot: setup.snapshot(vec![hack]),
    };
    let service = ActivationService::start(config, Arc::new(|| {}));
    assert!(service.wait_idle(WAIT), "the worker did not start");

    for (request, shown) in [(Request::Activate(vec![h]), FaceState::Active), (Request::Deactivate(vec![h]), FaceState::Inactive)] {
        service.send(request);
        wait_for(&service, |state| *state.face(h) == shown);
        go.send(()).unwrap();
        assert!(service.wait_idle(WAIT), "the worker did not finish");
        assert!(!waited_out.load(std::sync::atomic::Ordering::SeqCst), "{shown:?} showed only after the notice gave up waiting");
    }
}

/// A font activated and deactivated right after shows as off while the system's programs are still
/// being told of the activation. They are told of the deactivation too before the app is gone,
/// whether or not it deactivates every font as it quits.
#[test]
fn a_deactivation_right_after_an_activation_does_not_wait_for_the_notice_of_it() {
    for quits_off in [false, true] {
        let setup = Setup::new("svc-notice-next");
        let mut hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
        hack.check = Some(Check::Ok);
        let h = hack.faces[0].id;
        let (go, gate) = channel();
        let (waited_out, began) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let fake = Arc::new(Fake::default());
        let os = SlowNotice { os: Arc::clone(&fake), go: Mutex::new(gate), waited_out: Arc::clone(&waited_out), began: Arc::clone(&began) };
        let config = Config {
            dir: setup.dir(),
            os: Box::new(os),
            catalog: Catalog::of_files(Vec::new()),
            places: Places { os: Os::Unix, shipped: Vec::new(), store: None },
            link_dir: None,
            snapshot: setup.snapshot(vec![hack]),
        };
        let service = ActivationService::start(config, Arc::new(|| {}));
        assert!(service.wait_idle(WAIT), "the worker did not start");

        service.send(Request::Activate(vec![h]));
        wait_for(&service, |state| *state.face(h) == FaceState::Active && began.load(Ordering::SeqCst));
        service.send(Request::Deactivate(vec![h]));
        wait_for(&service, |state| *state.face(h) == FaceState::Inactive);
        assert!(!waited_out.load(Ordering::SeqCst) && !fake.calls().contains(&Call::Refresh), "the first notice still waits");
        let programs_answer = std::thread::spawn(move || {
            for _ in 0..2 {
                std::thread::sleep(Duration::from_millis(200));
                let _ = go.send(());
            }
        });
        assert!(service.quit(quits_off), "every font is off");
        drop(service);
        let told = fake.calls().iter().filter(|call| **call == Call::Refresh).count();
        assert_eq!(told, 2, "deactivates all as it quits: {quits_off}");
        programs_answer.join().unwrap();
    }
}

/// An activation that waits for a scan of the installed fonts is given up once all of its faces are
/// deactivated again, and only then: a face not among them is still activated after the scan.
#[test]
fn an_activation_is_given_up_when_its_fonts_are_deactivated_while_it_waits_for_a_scan() {
    for (name, off, kept) in [("both", &[0, 1][..], false), ("one", &[0], true)] {
        let mut setup = Setup::new("svc-give-up");
        let files = [setup.font("Hack-Regular.ttf", HACK_REGULAR), setup.font("Ubuntu-Light.ttf", UBUNTU_LIGHT)];
        let faces = [files[0].faces[0].id, files[1].faces[0].id];
        let os = Arc::new(Fake::default());
        let (held, catalog) = HeldScans::over(&mut setup, &os);
        let service = setup.start_over(files.to_vec(), &os, catalog);

        // The activation scans the fonts itself.
        held.hold.store(true, Ordering::SeqCst);
        held.touch();
        service.send(Request::Activate(faces.to_vec()));
        held.wait_listed();
        service.send(Request::Deactivate(off.iter().map(|&at| faces[at]).collect()));
        if !kept {
            wait_at_most(Duration::from_secs(5), &service, |state| faces.iter().all(|face| *state.face(*face) == FaceState::Inactive));
            assert_eq!(registrations(&os), 0, "{name}: nothing was registered");
        }
        held.go.send(()).unwrap();
        assert!(service.wait_idle(WAIT), "{name}: the scan ends");
        assert_eq!(service.state().face(faces[0]), &FaceState::Inactive, "{name}");
        assert_eq!(*service.state().face(faces[1]) == FaceState::Active, kept, "{name}");
        run(&service, Request::Activate(faces.to_vec()));
        assert!(faces.iter().all(|face| *service.state().face(*face) == FaceState::Active), "{name}: both can be activated again");
    }
}

/// The system's programs are told of the fonts a batch changed even when its outcome can't be
/// saved, by the app and by an uninstaller alike.
#[test]
fn the_system_s_programs_are_told_of_a_batch_whose_outcome_can_t_be_saved() {
    // Once the file is unregistered, a folder in the ledger's place, so the next save fails.
    let block = |ledger: PathBuf| {
        move |_: &BTreeSet<Artifact>| {
            std::fs::remove_file(&ledger).unwrap();
            std::fs::create_dir(&ledger).unwrap();
        }
    };
    let told = |os: &Fake| {
        let calls = os.calls();
        let last = calls.iter().rposition(|call| matches!(call, Call::Unregister(_))).expect("the font is unregistered");
        calls[last..].contains(&Call::Refresh)
    };

    let setup = Setup::new("svc-notice-unsaved");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let h = hack.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack], &os);
    run(&service, Request::Activate(vec![h]));
    os.crash_after(1, block(setup.dir().join(LEDGER)));
    run(&service, Request::Deactivate(vec![h]));
    assert!(service.state().error.is_some(), "the outcome can't be saved");
    assert!(told(&os), "{:?}", os.calls());

    let setup = Setup::new("svc-notice-unsaved-headless");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let h = hack.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack], &os);
    run(&service, Request::Activate(vec![h]));
    drop(service);
    os.crash_after(1, block(setup.dir().join(LEDGER)));
    assert!(deactivate_everything(setup.dir(), &*os).is_err());
    assert!(told(&os), "{:?}", os.calls());

    // The batch a crash left unfinished, finished by the uninstaller.
    let setup = Setup::new("svc-notice-unsaved-settle");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let h = hack.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![hack], &os);
    run(&service, Request::Activate(vec![h]));
    drop(service);
    let ledger = setup.dir().join(LEDGER);
    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
    value["files"][0]["state"] = "removing".into();
    std::fs::write(&ledger, serde_json::to_vec(&value).unwrap()).unwrap();
    os.crash_after(1, block(ledger));
    assert!(deactivate_everything(setup.dir(), &*os).is_err());
    assert!(told(&os), "{:?}", os.calls());
}

/// Why what the user asked for could not be saved is told until they ask for something else,
/// whatever the app asks for by itself in between, and the same failure again counts as a new one.
#[test]
fn a_failure_of_the_user_s_request_is_told_until_their_next_one() {
    let setup = Setup::new("svc-error-stays");
    let hack = setup.font("Hack-Regular.ttf", HACK_REGULAR);
    let h = hack.faces[0].id;
    let snapshot = setup.snapshot(vec![hack.clone()]);
    let service = setup.start(vec![hack], &Arc::new(Fake::default()));
    run(&service, Request::Activate(vec![h]));
    assert_eq!((service.state().error.clone(), service.state().failures), (None, 0));

    // A folder in the backup's place, so no change of the ledger is saved.
    let backup = setup.dir().join(BACKUP);
    let _ = std::fs::remove_file(&backup);
    std::fs::create_dir(&backup).unwrap();
    for failures in [1, 2] {
        run(&service, Request::Deactivate(vec![h]));
        let by_itself = [Request::CheckInstalled, Request::Leaving(Vec::new()), Request::LibraryChanged(Arc::clone(&snapshot), setup.status(false))];
        for request in by_itself {
            run(&service, request.clone());
            let state = service.state();
            assert!(state.error.is_some(), "{request:?} takes the user's failure away");
            assert_eq!(state.failures, failures);
        }
    }

    std::fs::remove_dir(&backup).unwrap();
    run(&service, Request::Deactivate(vec![h]));
    let state = service.state();
    assert_eq!((state.face(h), &state.error), (&FaceState::Inactive, &None));
}

/// `font` as an uncompressed WOFF file: each table stored as it is, which the format allows.
fn woff(font: &[u8]) -> Vec<u8> {
    let be32 = |at: usize| u32::from_be_bytes(font[at..at + 4].try_into().unwrap());
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let (mut directory, mut data) = (Vec::new(), Vec::new());
    for i in 0..tables {
        let record = 12 + 16 * i;
        let (start, len) = (be32(record + 8) as usize, be32(record + 12) as usize);
        directory.extend_from_slice(&font[record..record + 4]);
        directory.extend_from_slice(&((44 + 20 * tables + data.len()) as u32).to_be_bytes());
        directory.extend_from_slice(&(len as u32).to_be_bytes());
        directory.extend_from_slice(&(len as u32).to_be_bytes());
        directory.extend_from_slice(&font[record + 4..record + 8]);
        data.extend_from_slice(&font[start..start + len]);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    let mut out = b"wOFF".to_vec();
    out.extend_from_slice(&font[0..4]);
    out.extend_from_slice(&((44 + directory.len() + data.len()) as u32).to_be_bytes());
    out.extend_from_slice(&(tables as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&(font.len() as u32).to_be_bytes());
    out.extend_from_slice(&[0, 1, 0, 0]);
    out.extend_from_slice(&[0; 20]);
    out.extend(directory);
    out.extend(data);
    out
}

/// The system can't register a web font: its face is activated by registering the plain font it
/// holds, unpacked into the activation folder, while the ledger names the web font.
#[test]
fn a_web_font_is_activated_as_its_unpacked_plain_font_which_deactivating_removes() {
    let setup = Setup::new("svc-woff");
    let entry = setup.font("Hack-Regular.woff", &woff(HACK_REGULAR));
    assert_eq!(entry.faces.len(), 1, "the scan reads the web font's face");
    let (face, path) = (entry.faces[0].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);

    run(&service, Request::Activate(vec![face]));
    assert_eq!(service.state().face(face), &FaceState::Active);
    let registered: Vec<Artifact> = os.registered().into_iter().collect();
    assert_eq!(registered.len(), 1, "{registered:?}");
    let plain = registered[0].file().to_path_buf();
    assert!(plain.starts_with(setup.dir()), "the plain font is in the activation folder: {}", plain.display());
    assert_eq!(plain.extension().and_then(|e| e.to_str()), Some("ttf"));
    assert_eq!(std::fs::read(&plain).unwrap().get(..4), Some(&[0, 1, 0, 0][..]), "the registered file is a plain font");
    let ledger = setup.ledger();
    assert_eq!(ledger.files.iter().map(|f| &f.path).collect::<Vec<_>>(), vec![&path], "the ledger names the web font");
    assert_eq!(Some(&ledger.files[0].sha256), sha256_file(&path).as_ref());

    run(&service, Request::Deactivate(vec![face]));
    assert!(os.registered().is_empty());
    assert!(!plain.exists(), "the plain font goes with its registration");
}

/// The activation folder can move with its app: the unpacked plain font is then gone while the
/// system still lists it, and the font loads nothing. The next start unpacks it again.
#[test]
fn a_web_font_whose_unpacked_file_is_gone_is_unpacked_again_at_the_next_start() {
    let setup = Setup::new("svc-woff-moved");
    let entry = setup.font("Hack-Regular.woff", &woff(HACK_REGULAR));
    let face = entry.faces[0].id;
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry.clone()], &os);
    run(&service, Request::Activate(vec![face]));
    let plain = os.registered().into_iter().next().expect("the font is registered").file().to_path_buf();
    drop(service);

    std::fs::remove_file(&plain).expect("the unpacked font goes");
    assert_eq!(os.registered().len(), 1, "the system still lists it");
    let service = setup.start(vec![entry], &os);
    assert_eq!(service.state().face(face), &FaceState::Active);
    let registered: Vec<Artifact> = os.registered().into_iter().collect();
    assert_eq!(registered.len(), 1, "{registered:?}");
    assert!(registered[0].file().exists(), "the registered file is there again");
}

/// `font` with its table `tag` under a tag no program knows.
fn without(font: &[u8], tag: &[u8; 4]) -> Vec<u8> {
    let mut font = font.to_vec();
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let at = (0..tables).map(|i| 12 + 16 * i).find(|&at| font[at..at + 4] == *tag).unwrap();
    font[at + 3] = b'~';
    font
}

/// A web font without names is in a file called as an installed font, as a kind of font, or as
/// neither: the first two wait for the user, whose "activate anyway" is remembered.
#[test]
fn an_unnamed_web_font_called_as_an_installed_font_waits_for_the_user() {
    for (file, asks) in [("hack.woff", true), ("Hack-Regular.woff", true), ("monospace.woff", true), ("other.woff", false)] {
        let mut setup = Setup::new("svc-woff-called");
        setup.install("Hack-Regular.ttf", HACK_REGULAR);
        let entry = setup.font(file, &woff(&without(UBUNTU_LIGHT, b"name")));
        let (face, path) = (entry.faces[0].id, entry.key.path.clone());
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![entry], &os);
        run(&service, Request::Activate(vec![face]));
        assert_eq!(service.state().decision.is_some(), asks, "{file}");
        assert_eq!(os.registered().is_empty(), asks, "{file}");
        if let Some(decision) = service.state().decision.clone() {
            let answer = Resolution::Finding { path, face, answer: Answer::ActivateAnyway };
            run(&service, Request::Resolve(Answers { decision: decision.id, answers: vec![answer] }));
            assert_eq!(service.state().face(face), &FaceState::Active, "{file}");
            run(&service, Request::Deactivate(vec![face]));
            run(&service, Request::Activate(vec![face]));
        }
        assert_eq!(service.state().face(face), &FaceState::Active, "{file}");
    }
}

/// The file of an active web font without names is renamed to an installed font's name, which the font
/// would take: it goes off until the user answers.
#[test]
fn an_active_unnamed_web_font_renamed_to_an_installed_name_waits_for_the_user() {
    let mut setup = Setup::new("svc-woff-renamed");
    setup.install("Hack-Regular.ttf", HACK_REGULAR);
    let entry = setup.font("other.woff", &woff(&without(UBUNTU_LIGHT, b"name")));
    let (face, old) = (entry.faces[0].id, entry.key.path.clone());
    let os = Arc::new(Fake::default());
    let service = setup.start(vec![entry], &os);
    run(&service, Request::Activate(vec![face]));
    assert_eq!(service.state().face(face), &FaceState::Active);

    let path = setup.library.join("hack regular.woff");
    std::fs::rename(&old, &path).unwrap();
    let renamed = read_file(&path).unwrap();
    assert_eq!(renamed.faces[0].id, face);
    run(&service, Request::LibraryChanged(setup.snapshot(vec![renamed]), setup.status(false)));
    let decision = service.state().decision.clone().expect("a decision");
    assert!(os.registered().is_empty());

    let answer = Resolution::Finding { path, face, answer: Answer::ActivateAnyway };
    run(&service, Request::Resolve(Answers { decision: decision.id, answers: vec![answer] }));
    assert_eq!(service.state().face(face), &FaceState::Active);
    assert_eq!(os.registered().len(), 1);
}

/// Two web fonts with one file name and no names inside: each is activated as a plain font named after
/// the file, with a PostScript name of its own. One damaged otherwise is refused.
#[test]
fn web_fonts_without_names_are_activated_under_their_file_name() {
    let setup = Setup::new("svc-woff-unnamed");
    let font = |folder: &str, bytes: &[u8]| {
        std::fs::create_dir_all(setup.library.join(folder)).unwrap();
        setup.font(&format!("{folder}/font.woff"), &woff(&without(bytes, b"name")))
    };
    let entries = [font("a", HACK_REGULAR), font("b", UBUNTU_LIGHT), font("c", &without(HACK_REGULAR, b"cmap"))];
    let [a, b, damaged] = [0, 1, 2].map(|i: usize| entries[i].faces[0].id);
    let os = Arc::new(Fake::default());
    let service = setup.start(entries.to_vec(), &os);
    let copies = || -> Vec<(PathBuf, Vec<u8>)> {
        os.registered().iter().map(|artifact| (artifact.file().to_path_buf(), std::fs::read(artifact.file()).unwrap())).collect()
    };

    run(&service, Request::Activate(vec![a, b, damaged]));
    let state = service.state();
    assert_eq!((state.face(a), state.face(b)), (&FaceState::Active, &FaceState::Active));
    assert!(matches!(state.face(damaged), FaceState::Blocked(Blocked::Damaged(_))), "{:?}", state.face(damaged));
    let first = copies();
    assert_eq!(first.len(), 2);
    let mut postscript = BTreeSet::new();
    for (path, _) in &first {
        let copy = read_file(path).unwrap();
        assert_eq!((copy.faces[0].family.as_str(), copy.faces[0].style.as_str()), ("font", "Regular"));
        postscript.extend(copy.faces[0].postscript_name.clone());
    }
    assert_eq!(postscript.len(), 2, "{postscript:?}");

    run(&service, Request::Deactivate(vec![a, b]));
    assert!(first.iter().all(|(path, _)| !path.exists()), "the plain fonts go with their registrations");
    run(&service, Request::Activate(vec![a, b]));
    assert!(copies() == first, "the same plain fonts again");
}

/// On a disk that ignores case, a web font renamed only in case would otherwise have its new
/// plain font in the old one's place, and lose it when the old one is discarded.
#[test]
fn web_fonts_whose_names_differ_only_in_case_have_their_plain_fonts_in_different_folders() {
    let folder = |name: &str| {
        let setup = Setup::new("svc-woff-case");
        let entry = setup.font(name, &woff(HACK_REGULAR));
        let face = entry.faces[0].id;
        let os = Arc::new(Fake::default());
        let service = setup.start(vec![entry], &os);
        run(&service, Request::Activate(vec![face]));
        let registered = os.registered();
        let [plain] = &registered.iter().collect::<Vec<_>>()[..] else { panic!("one font is registered: {registered:?}") };
        plain.file().parent().unwrap().file_name().unwrap().to_owned()
    };
    assert_ne!(folder("hack.woff"), folder("Hack.woff"));
    assert_eq!(folder("Hack.woff"), folder("Hack.woff"), "the same font has the same folder each time");
}
