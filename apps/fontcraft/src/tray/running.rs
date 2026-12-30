//! One FontCraft at a time while it closes to the tray: a second start asks the first to show its
//! window, and ends. The first listens on a port of this computer only, and leaves the port and a
//! word of its own in a file in the library's data folder, so a portable copy or a test profile
//! finds only itself, and a portable copy only its own user's. All another program could do with
//! them is show the window.

use std::hash::{BuildHasher as _, RandomState};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Ask, Request};
use crate::prefs::{self, DataPlace};

/// The file that says where the running app listens.
const FILE: &str = "running";
/// How long either side waits for the other, which is on the same computer.
const WAIT: Duration = Duration::from_millis(500);
/// The longest line either side reads.
const LINE: u64 = 128;

/// Where the file is. Several users can share a portable copy's data, and the window of one can't be
/// shown to another, so each has a folder of their own there.
fn folder(place: DataPlace) -> Option<PathBuf> {
    match place {
        DataPlace::At { library, portable: Some(_), .. } => Some(library.join("starts").join(prefs::this_account())),
        DataPlace::At { library, portable: None, .. } => Some(library),
        DataPlace::Nowhere => None,
    }
}

/// The running app's side, until it is dropped.
pub struct Running {
    file: PathBuf,
    /// What the file holds: the port and the word.
    said: String,
}

impl Running {
    /// Listens for other starts. `None` when it can't, and then a second start opens a window of its own.
    pub fn start(ask: Ask) -> Option<Self> {
        Running::start_in(&folder(prefs::data_place())?, ask).map_err(|e| log::warn!("another start of FontCraft won't find this one: {e}")).ok()
    }

    fn start_in(dir: &Path, ask: Ask) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let word = format!("{:016x}{:016x}", RandomState::new().hash_one(port), RandomState::new().hash_one(std::process::id()));
        let (file, said) = (dir.join(FILE), format!("{port} {word}"));
        std::fs::create_dir_all(dir)?;
        std::fs::write(&file, &said)?;
        // `Running` is made only once the file is written and the thread answers: its drop asks that
        // thread to end, and a listener nobody accepts on would make it wait.
        let spawned = std::thread::Builder::new().name("other-starts".to_owned()).spawn(move || {
            for stream in listener.incoming().flatten() {
                match answer(stream, &word) {
                    Some(Asked::Show) => ask(Request::Show),
                    Some(Asked::End) => return,
                    Some(Asked::Nothing) | None => {}
                }
            }
        });
        if let Err(e) = spawned {
            let _ = std::fs::remove_file(&file);
            return Err(e);
        }
        Ok(Running { file, said })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        say(&self.said, "end");
        // Another app may have written its own since.
        if std::fs::read_to_string(&self.file).is_ok_and(|said| said == self.said) {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

/// What a caller that knows the word asks.
enum Asked {
    Show,
    Nothing,
    End,
}

/// Reads what a caller asks, and answers with the word turned round, which shows it is this app.
fn answer(mut stream: TcpStream, word: &str) -> Option<Asked> {
    let line = read_line(&stream)?;
    let asked = match line.strip_prefix(word)?.trim() {
        "show" => Asked::Show,
        "stay" => Asked::Nothing,
        "end" => Asked::End,
        _ => return None,
    };
    writeln!(stream, "{}", turned(word)).ok()?;
    Some(asked)
}

fn turned(word: &str) -> String {
    word.chars().rev().collect()
}

fn read_line(stream: &TcpStream) -> Option<String> {
    stream.set_read_timeout(Some(WAIT)).ok()?;
    let mut line = String::new();
    BufReader::new(stream.take(LINE)).read_line(&mut line).ok()?;
    Some(line.trim_end().to_owned())
}

/// Asks the app that wrote `said` for `what`. Returns whether it answered.
fn say(said: &str, what: &str) -> bool {
    let ask = || {
        let (port, word) = said.split_once(' ')?;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port.parse().ok()?));
        let mut stream = TcpStream::connect_timeout(&address, WAIT).ok()?;
        writeln!(stream, "{word} {what}").ok()?;
        read_line(&stream).filter(|answer| *answer == turned(word))
    };
    ask().is_some()
}

/// Whether a FontCraft that closes to the tray runs already, which this start then leaves the work to.
/// It shows its window, unless this start would have opened none (`quiet`).
pub fn hand_over(quiet: bool) -> bool {
    folder(prefs::data_place()).is_some_and(|dir| hand_over_in(&dir, quiet))
}

fn hand_over_in(dir: &Path, quiet: bool) -> bool {
    std::fs::read_to_string(dir.join(FILE)).is_ok_and(|said| say(&said, if quiet { "stay" } else { "show" }))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::*;
    use crate::library::flow_tests::temp_folder;

    #[test]
    fn a_second_start_shows_the_running_app_until_it_ends_and_takes_no_other_program_for_it() {
        let dir = temp_folder("running");
        assert!(!hand_over_in(&dir.0, false), "nothing runs");
        let (asked, requests) = mpsc::channel();
        let ask: Ask = Arc::new(move |request| asked.send(request).unwrap());
        let running = Running::start_in(&dir.0, ask).unwrap();
        assert!(hand_over_in(&dir.0, true));
        assert!(hand_over_in(&dir.0, false));
        assert_eq!(requests.recv_timeout(Duration::from_secs(5)), Ok(Request::Show));
        assert!(requests.try_recv().is_err(), "a quiet start shows nothing");

        // The file of an app that was killed names a port another program has now.
        let (port, _) = running.said.split_once(' ').unwrap();
        std::fs::write(dir.0.join(FILE), format!("{port} another")).unwrap();
        assert!(!hand_over_in(&dir.0, false));

        std::fs::write(dir.0.join(FILE), &running.said).unwrap();
        drop(running);
        assert!(!hand_over_in(&dir.0, false), "it has ended");
    }
}
