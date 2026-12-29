use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{Looks, Programs, SAME_OPENING, Watcher, argument};
use crate::recent::{Place, Recent};

/// A folder of a test's own, removed with it.
pub(crate) struct Folder(pub PathBuf);

impl Folder {
    pub(crate) fn new() -> Folder {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("craft-font-opened-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    pub(crate) fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn only_a_program_given_one_document_opens_it() {
    let folder = Folder::new();
    let path = |name: &str| folder.0.join(name).into_os_string();
    let arguments = |given: &[OsString]| argument(&[&[path("app.exe")], given].concat());
    assert_eq!(arguments(&["--new".into(), path("a.docx")]), Some(folder.0.join("a.docx")));
    assert_eq!(arguments(&[path("a.docx"), path("b.docx")]), None);
    assert_eq!(arguments(&[path("a.docx"), "b.docx".into()]), None, "one of two may be given by a relative path");
    assert_eq!(arguments(&[path("a.txt")]), None);
    assert_eq!(arguments(&["a.docx".into()]), None, "a relative path may be another folder's");
    assert_eq!(arguments(&[path("~$a.docx")]), None, "an office app's lock file");
}

/// Stands for an app: runs until it is stopped when [`a_program_started_with_a_document_is_seen`]
/// starts it, and does nothing in a normal run.
#[test]
fn waits_as_an_app() {
    if std::env::var_os("CRAFT_TEST_WAITS").is_some() {
        std::thread::sleep(Duration::from_secs(60));
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn a_program_started_with_a_document_is_seen() {
    let folder = Folder::new();
    let document = folder.file("a.svg", br#"<svg><text font-family="Some Face"/></svg>"#);
    let mut looks = Looks::new(None, Programs::new());
    assert_eq!(looks.look(Instant::now()), Vec::<PathBuf>::new());
    let mut app = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "opened::tests::waits_as_an_app"])
        .arg(&document)
        .env("CRAFT_TEST_WAITS", "1")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let seen = (0..100).find_map(|_| {
        std::thread::sleep(Duration::from_millis(50));
        looks.look(Instant::now()).pop()
    });
    app.kill().and_then(|()| app.wait()).unwrap();
    assert_eq!(seen, Some(document));
    let kept = looks.programs.system.processes().values().filter(|program| !program.cmd().is_empty()).count();
    assert_eq!(kept, 0, "no program's arguments are kept");
}

#[test]
fn one_opening_is_reported_once_and_a_later_one_again() {
    let folder = Folder::new();
    let document = folder.file("a.svg", b"<svg/>");
    let entry = crate::recent::tests::link(b"", Some(&document.to_string_lossy()));
    let mut looks = Looks::new(Some(Recent::new(Place::Links(folder.0.clone()))), Programs::new());
    // A program another test starts at the same time is seen too.
    let mut look = |now| looks.look(now).into_iter().filter(|path| path.starts_with(&folder.0)).collect::<Vec<_>>();
    let start = Instant::now();
    look(start);
    folder.file("one.lnk", &entry);
    assert_eq!(look(start), std::slice::from_ref(&document));
    folder.file("two.lnk", &entry);
    assert_eq!(look(start), Vec::<PathBuf>::new());
    folder.file("three.lnk", &entry);
    assert_eq!(look(start + SAME_OPENING * 2), [document]);
}

#[test]
fn the_watcher_reads_what_was_opened_and_ends_when_dropped() {
    let folder = Folder::new();
    let document = folder.file("a.svg", br#"<svg><text font-family="Some Face"/></svg>"#);
    let entry = crate::recent::tests::link(b"", Some(&document.to_string_lossy()));
    let place = Place::Links(folder.0.clone());
    let (woken, wakes) = std::sync::mpsc::channel();
    let watcher = Watcher::over(
        || Looks::new(Some(Recent::new(place)), Programs::new()),
        Duration::from_millis(20),
        move || {
            let _ = woken.send(());
        },
    )
    .unwrap();
    // The first look learns the folder, so a link counts once it comes after that.
    let opened = (0..100).find_map(|n| {
        folder.file(&format!("{n}.lnk"), &entry);
        wakes.recv_timeout(Duration::from_millis(100)).ok().and_then(|()| watcher.next_opened()).filter(|opened| opened.path == document)
    });
    let opened = opened.unwrap();
    assert_eq!(opened.fonts.unwrap()[0].name(), "Some Face");
    drop(watcher);
    // The thread drops `wake`, and the channel in it, as it ends.
    let ended = (0..100).any(|_| wakes.recv_timeout(Duration::from_secs(5)) == Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    assert!(ended);
}
