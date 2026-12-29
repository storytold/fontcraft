//! The fonts a document names, and the documents other apps open. No UI.
//!
//! [`read`] reads a document's file and lists the fonts its text uses; [`Watcher`] reports the
//! documents opened in other apps. A document is hostile input: only a regular file is read, each
//! read has a limit, and a reader that fails costs that document alone.
//!
//! A format the readers can't tell the fonts of gives an [`Unread`], never an empty list, so
//! nobody mistakes "not known" for "needs no fonts".

mod office;
mod opened;
mod print;
mod read;
mod recent;

pub use opened::{Opened, Sight, Watcher, sight};
pub use read::{Kind, NeededFont, Unread, read};
