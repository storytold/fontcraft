//! The fonts a document names. No UI.
//!
//! [`Reading`] reads a document in a second process and hands back the fonts its text uses. That
//! process is the app's own program, started with [`ARGUMENT`], where [`serve`] runs [`read`]. A
//! document is hostile input: whatever it does to its reader, the app only loses that document's
//! answer.
//!
//! A format the readers can't tell the fonts of gives an [`Unread`], never an empty list, so
//! nobody mistakes "not known" for "needs no fonts".

mod answer;
mod child;
mod office;
mod print;
mod process;
mod read;

pub use child::{ARGUMENT, MEMORY, serve};
pub use process::Reading;
pub use read::{EXTENSIONS, Kind, NeededFont, Unread, read};
