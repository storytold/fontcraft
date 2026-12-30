//! The app's side of the second process.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::answer::{MAX_ANSWER, ask, decode};
use crate::child::ARGUMENT;
use crate::read::{NeededFont, Unread};

/// How long the process gets. It ends itself sooner.
const TIME: Duration = Duration::from_secs(18);

type Fonts = Result<Vec<NeededFont>, Unread>;

/// The process, for the thread that waits for it and for a stop.
#[derive(Default)]
struct Slot {
    child: Option<Child>,
    stopped: bool,
}

impl Slot {
    /// Ends the process, if it still runs, and takes in that it ended.
    fn end(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A document being read in a process of its own. Dropping it stops the reading.
pub struct Reading {
    answer: Receiver<Fonts>,
    slot: Arc<Mutex<Slot>>,
}

impl Reading {
    /// Reads the document at `path` with `program`, which calls [`crate::serve`] when it is started
    /// with [`ARGUMENT`]; `wake` is called once the answer is there.
    pub fn start(program: PathBuf, path: PathBuf, wake: impl FnOnce() + Send + 'static) -> Reading {
        let (send, answer) = channel();
        let slot = Arc::new(Mutex::new(Slot::default()));
        let own = Arc::clone(&slot);
        let started = std::thread::Builder::new().name("document-fonts".to_owned()).spawn(move || {
            let _ = send.send(run(&program, path, &own));
            wake();
        });
        if let Err(e) = started {
            log::warn!("no thread to read a document: {e}");
        }
        Reading { answer, slot }
    }

    /// The document's fonts, or why they are not known, once there; `None` while it is read.
    pub fn poll(&self) -> Option<Fonts> {
        match self.answer.try_recv() {
            Ok(fonts) => Some(fonts),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(Unread::Stopped)),
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        slot.stopped = true;
        slot.end();
    }
}

fn run(program: &Path, path: PathBuf, slot: &Mutex<Slot>) -> Fonts {
    let lock = || slot.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut input, output) = {
        let mut slot = lock();
        if slot.stopped {
            return Err(Unread::Stopped);
        }
        let mut child = match Command::new(program).arg(ARGUMENT).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            Ok(child) => child,
            Err(e) => {
                log::warn!("the program that reads documents can't be started: {e}");
                return Err(Unread::Stopped);
            }
        };
        let pipes = child.stdin.take().zip(child.stdout.take());
        slot.child = Some(child);
        let Some(pipes) = pipes else {
            slot.end();
            return Err(Unread::Stopped);
        };
        pipes
    };
    // On a thread of its own, as a process that neither reads nor answers would hold this one.
    let (send, answer) = channel();
    let talk = move || {
        let _ = send.send(ask(&mut input, &path).map_or(Err(Unread::Stopped), |()| answer_in(output)));
        // Only now: the end of its input ends the process.
        drop(input);
    };
    let fonts = match std::thread::Builder::new().spawn(talk) {
        Ok(_) => answer.recv_timeout(TIME).unwrap_or(Err(Unread::Stopped)),
        Err(_) => Err(Unread::Stopped),
    };
    lock().end();
    fonts
}

/// The answer in the process's output, of which no more is read than an answer may take.
fn answer_in(output: impl Read) -> Fonts {
    let mut bytes = Vec::new();
    match output.take(MAX_ANSWER + 1).read_to_end(&mut bytes) {
        Ok(_) => decode(&bytes),
        Err(_) => Err(Unread::Stopped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answer::encode;

    #[test]
    fn an_answer_without_an_end_is_not_read_to_the_end() {
        let answer = encode(Ok(Vec::new())).expect("an answer");
        assert_eq!(answer_in(answer.as_slice()), Ok(Vec::new()));
        assert_eq!(answer_in(answer.chain(std::io::repeat(b'x'))), Err(Unread::Stopped));
    }
}
