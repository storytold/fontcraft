//! The Fonts panel: the installed fonts, the Google Fonts and Noto catalogues, and installing and removing through
//! the suite's font store.

mod i18n;

pub(crate) mod app;
pub(crate) mod browse;
pub(crate) mod clash;
pub(crate) mod details;
pub(crate) mod faces;
pub(crate) mod jobs;
pub(crate) mod legal;
pub(crate) mod samples;
pub(crate) mod specimen;
pub(crate) mod subsets;

pub use app::{FontsCommand, FontsPanel, FontsPanelView, FontsPanelWords, Options, Tab, install_interface_fonts};

#[cfg(test)]
mod tests;
