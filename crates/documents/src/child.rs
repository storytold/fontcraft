//! The second process: it reads one document and ends.

use std::io::{Read as _, Write as _};
use std::process::ExitCode;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::answer::{asked, encode};
use crate::read::read;

/// The argument the app starts its program with to read a document.
pub const ARGUMENT: &str = "--document-fonts";
/// The most memory the process may take. The app's allocator refuses more than this, which aborts
/// the process.
pub const MEMORY: usize = 1 << 30;
/// Where the process gives up on its own, before the allocator does.
const GIVE_UP_AT: usize = MEMORY / 8 * 7;
/// How long it may take.
const TIME: Duration = Duration::from_secs(15);
/// How often its memory is looked at.
const LOOK: Duration = Duration::from_millis(5);
/// The reader's stack: documents nest.
const STACK: usize = 16 << 20;

/// Reads the document whose path stands in the standard input, and writes its fonts or why they are
/// not known to the standard output. `memory` tells the bytes the process has allocated. A document
/// that takes too much memory or time gets no answer.
pub fn serve(memory: impl Fn() -> usize) -> ExitCode {
    let started = Instant::now();
    let Ok(path) = asked(&mut std::io::stdin()) else { return ExitCode::FAILURE };
    // The app keeps the input open until it has the answer, so its end is the app's.
    let app = std::thread::Builder::new().spawn(|| {
        let _ = std::io::stdin().read(&mut [0]);
        std::process::exit(1);
    });
    let (send, answer) = channel();
    let reader = std::thread::Builder::new().stack_size(STACK).spawn(move || send.send(encode(read(&path))));
    if app.is_err() || reader.is_err() {
        return ExitCode::FAILURE;
    }
    loop {
        match answer.recv_timeout(LOOK) {
            Ok(Some(bytes)) => {
                let mut out = std::io::stdout();
                let sent = out.write_all(&bytes).and_then(|()| out.flush());
                return if sent.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
            }
            Err(RecvTimeoutError::Timeout) if memory() < GIVE_UP_AT && started.elapsed() < TIME => {}
            // Its reader panicked, or is over a limit.
            _ => return ExitCode::FAILURE,
        }
    }
}
