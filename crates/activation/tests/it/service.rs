//! The activation worker with the fake backend. The fonts are the Hack and Ubuntu faces egui ships
//! (`epaint_default_fonts`: Hack under the MIT and Bitstream Vera licences, Ubuntu under the Ubuntu
//! Font Licence), and a variant of Hack edited in the test.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft::font_catalog::{Catalog, Os};
use craft_font_activation::conflicts::{Answer, Places};
use craft_font_activation::fake::Call;
use craft_font_activation::ledger::LEDGER;
use craft_font_activation::{
    ActivationService, Answers, Artifact, Blocked, Config, FaceState, Fake, Ledger, LedgerStore, ReadOnly, Refused, Request, Resolution, Waiting,
    deactivate_everything, sha256_file,
};
use craft_font_library::{Check, FaceId, FileEntry, Issue, Snapshot, Status, read_file};
use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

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
        let config = Config {
            dir: self.dir(),
            os: Box::new(Arc::clone(os)),
            catalog: Catalog::of_files(self.installed.clone()),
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
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
    let mut font = font.to_vec();
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == b"glyf").unwrap();
    let (offset, len) = (be32(&font, record + 8) as usize, be32(&font, record + 12) as usize);
    font[offset + len / 2] ^= 1;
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
    let deadline = std::time::Instant::now() + WAIT;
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
    let os = SlowNotice { os: Arc::new(Fake::default()), go: Mutex::new(gate), waited_out: Arc::clone(&waited_out) };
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
