//! Which documents other apps open, seen from outside: the system's list of recent files, and the
//! programs that start with a document as their argument.
//!
//! Nothing goes into another app's process, nothing needs more rights than the user has, and
//! nothing is kept: a program's arguments are looked at once for a document's path and dropped.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::read::{Kind, NeededFont, Unread, read};
use crate::recent::{Recent, file_url};

/// Between two looks. A look at the processes takes some milliseconds.
const PAUSE: Duration = Duration::from_millis(1500);
/// One opening shows up in both places, and a save writes the list again.
const SAME_OPENING: Duration = Duration::from_secs(30);

/// How much of what other apps open can be seen here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sight {
    /// The system's list of recent files, and the programs that start with a document.
    Full,
    /// The system keeps no list of recent files: only programs that start with a document.
    StartsOnly,
    /// Nothing: macOS tells no other app, and a sandbox hides the other apps.
    Nothing,
}

/// How much of what other apps open can be seen on this system.
pub fn sight() -> Sight {
    if cfg!(target_os = "macos") || std::env::var_os("FLATPAK_ID").is_some() {
        Sight::Nothing
    } else if keeps_recent_files() {
        Sight::Full
    } else {
        Sight::StartsOnly
    }
}

/// Whether the user lets Windows list the files they open.
#[cfg(windows)]
fn keeps_recent_files() -> bool {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
    !key.and_then(|key| key.get_value::<u32, _>("Start_TrackDocs")).is_ok_and(|keeps| keeps == 0)
}

#[cfg(not(windows))]
fn keeps_recent_files() -> bool {
    true
}

/// A document another app opened, with the fonts it uses.
#[derive(Clone, Debug)]
pub struct Opened {
    /// The document's file.
    pub path: PathBuf,
    /// Its fonts, or why they are not known.
    pub fonts: Result<Vec<NeededFont>, Unread>,
}

/// Watches what other apps open, on a thread of its own, until it is dropped.
pub struct Watcher {
    opened: Receiver<Opened>,
    /// Ends the thread as it is dropped.
    _stop: Sender<()>,
}

impl Watcher {
    /// Starts watching; `wake` is called after each document found. `None` where nothing can be
    /// seen.
    pub fn start(wake: impl Fn() + Send + 'static) -> Option<Watcher> {
        if sight() == Sight::Nothing {
            return None;
        }
        Watcher::over(|| Looks::new(Recent::of_this_system(), Programs::new()), PAUSE, wake)
    }

    fn over(looks: impl FnOnce() -> Looks + Send + 'static, pause: Duration, wake: impl Fn() + Send + 'static) -> Option<Watcher> {
        let (found, opened) = channel();
        let (stop, stopped) = channel::<()>();
        let run = move || {
            let mut looks = looks();
            loop {
                for path in looks.look(Instant::now()) {
                    let fonts = read(&path);
                    if found.send(Opened { path, fonts }).is_err() {
                        return;
                    }
                    wake();
                }
                if stopped.recv_timeout(pause) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        };
        match std::thread::Builder::new().name("opened-documents".to_owned()).spawn(run) {
            Ok(_) => Some(Watcher { opened, _stop: stop }),
            Err(e) => {
                log::warn!("opened documents can't be watched: {e}");
                None
            }
        }
    }

    /// The next document another app opened.
    pub fn next_opened(&self) -> Option<Opened> {
        self.opened.try_recv().ok()
    }
}

/// Both places, and the documents reported a moment ago.
struct Looks {
    recent: Option<Recent>,
    programs: Programs,
    reported: HashMap<PathBuf, Instant>,
}

impl Looks {
    fn new(recent: Option<Recent>, programs: Programs) -> Looks {
        Looks { recent, programs, reported: HashMap::new() }
    }

    /// The documents opened since the last look, each once.
    fn look(&mut self, now: Instant) -> Vec<PathBuf> {
        let mut found = self.programs.opened();
        found.extend(self.recent.as_mut().map(Recent::opened).unwrap_or_default());
        self.reported.retain(|_, at| now.duration_since(*at) < SAME_OPENING);
        found.retain(|path| is_document(path) && path.is_file() && self.reported.insert(same_name(path), now).is_none());
        found
    }
}

/// `path` as the key of its file: Windows' two sources may differ in case.
fn same_name(path: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(path.to_string_lossy().to_lowercase()) } else { path.to_owned() }
}

/// Whether `path` is a document read here, and not the lock file an office app puts beside one.
fn is_document(path: &Path) -> bool {
    let lock = path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        name.starts_with("~$") || name.starts_with(".~lock")
    });
    !lock && Kind::of(path).is_some()
}

/// The user's programs, to see new ones.
struct Programs {
    system: System,
    /// Each program running, by its number and the time it started. `None` before the first look.
    known: Option<HashSet<(Pid, u64)>>,
    /// Programs first seen at the last look: a program may not have its arguments right away.
    fresh: Vec<Pid>,
}

impl Programs {
    fn new() -> Programs {
        Programs { system: System::new(), known: None, fresh: Vec::new() }
    }

    /// The document each program started since the last looks has as its argument.
    fn opened(&mut self) -> Vec<PathBuf> {
        self.system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        // Linux lists threads as processes too; they are no programs.
        let programs = self.system.processes().iter().filter(|(_, process)| process.thread_kind().is_none());
        let running: HashSet<(Pid, u64)> = programs.map(|(pid, process)| (*pid, process.start_time())).collect();
        let Some(known) = self.known.replace(running) else { return Vec::new() };
        let new: Vec<Pid> = self.known.iter().flatten().filter(|program| !known.contains(program)).map(|(pid, _)| *pid).collect();
        let mut look_at = std::mem::replace(&mut self.fresh, new.clone());
        look_at.extend(new);
        let Ok(own) = sysinfo::get_current_pid() else { return Vec::new() };
        look_at.retain(|pid| *pid != own);
        if look_at.is_empty() {
            return Vec::new();
        }
        look_at.push(own);
        // A record of its own, dropped with the arguments in it as this look ends.
        let mut details = System::new();
        details.refresh_processes_specifics(ProcessesToUpdate::Some(&look_at), false, ProcessRefreshKind::nothing().with_user(UpdateKind::Always));
        look_at.pop();
        let user = details.process(own).and_then(sysinfo::Process::user_id).cloned();
        look_at.retain(|pid| details.process(*pid).is_some_and(|process| process.user_id() == user.as_ref()));
        details.refresh_processes_specifics(ProcessesToUpdate::Some(&look_at), false, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
        look_at.iter().filter_map(|pid| details.process(*pid)).filter_map(|process| argument(process.cmd())).collect()
    }
}

/// The one document among a program's arguments. A program given several, such as a converter or
/// a search, opens none for the user to work on.
fn argument(arguments: &[OsString]) -> Option<PathBuf> {
    let document = |argument: &OsString| {
        let path = argument.to_str().and_then(file_url).unwrap_or_else(|| PathBuf::from(argument.as_os_str() as &OsStr));
        is_document(&path).then_some(path)
    };
    let mut documents = arguments.iter().skip(1).filter_map(document);
    let first = documents.next()?;
    // Where a relative path starts isn't known.
    (documents.next().is_none() && first.is_absolute()).then_some(first)
}

#[cfg(test)]
#[path = "opened_tests.rs"]
pub(crate) mod tests;
