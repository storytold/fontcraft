//! Web fonts (WOFF, WOFF2) in activation. The system can't register a web font, so the plain font
//! it holds is written to the activation folder's [`FOLDER`], in a folder of its own named by a
//! hash of the web font's sha256 and name, and that file is registered in its place. The ledger
//! names the web font, its sha256 and the artifact made for the plain font, so the identity checks
//! read the user's file, and the plain font goes when no ledger entry's artifact names it any more.
//! A web font short of names gets them in its plain font ([`plain_copy`]), the same ones each time
//! it is written.

use std::path::{Path, PathBuf};

use craft_font_library::{WebFont, plain_copy, plain_extension, read_font_file};

use crate::backend::{FileJob, OsError};
use crate::journal::sha256_bytes;
use crate::ledger::Ledger;

/// The folder of plain fonts in the activation folder.
pub const FOLDER: &str = "unpacked";

/// The job the backend gets for `job`: the same job for a plain font; for a web font, one that
/// names the plain font it holds, written into `dir` (the activation folder) now.
pub(crate) fn os_job(dir: &Path, job: &FileJob) -> Result<FileJob, OsError> {
    // A file that is not a regular one (a pipe named like a font) is refused, not passed on. One
    // that can't be opened goes on as a plain font: the system reports it when it registers it.
    match WebFont::of_regular_file(&job.path) {
        Ok(Some(_)) => {}
        Ok(None) => return Ok(job.clone()),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Err(OsError::Failed(format!("the file can't be read: {e}"))),
        Err(_) => return Ok(job.clone()),
    }
    let data = read_font_file(&job.path).map_err(|e| OsError::Failed(format!("the file can't be read: {e}")))?;
    if sha256_bytes(&data) != job.sha256 {
        return Err(OsError::Failed("the file changed while it was being activated".into()));
    }
    let font = plain_copy(data, &job.path).map_err(|e| OsError::Damaged(e.to_string()))?;
    let stem = job.path.file_stem().map_or_else(|| "font".into(), |s| s.to_string_lossy());
    // Names that differ only in case get different folders: on a disk that ignores case they would
    // be one file in one folder, which discarding the old name would delete.
    let folder = sha256_bytes(format!("{}/{stem}", job.sha256).as_bytes());
    let path = dir.join(FOLDER).join(folder).join(format!("{stem}.{}", plain_extension(&font)));
    if std::fs::read(&path).ok().as_deref() != Some(font.as_slice()) {
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| craft::atomic::atomic_write(&path, &font));
        written.map_err(|e| OsError::Failed(format!("the unpacked font can't be written: {e}")))?;
    }
    Ok(FileJob { path, ..job.clone() })
}

/// Removes the plain font `file` when it is one of `dir`'s and no artifact in `ledger` names it.
pub(crate) fn discard(dir: &Path, file: &Path, ledger: &Ledger) {
    let folder = dir.join(FOLDER);
    if !file.starts_with(&folder) || ledger.files.iter().any(|f| f.artifact.file() == file) {
        return;
    }
    match std::fs::remove_file(file) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log::warn!("{}: the unpacked font can't be removed: {e}", file.display()),
    }
    // Its own folder, once empty.
    if let Some(parent) = file.parent().filter(|p| *p != folder) {
        let _ = std::fs::remove_dir(parent);
    }
}

/// Removes every plain font in `dir` that no artifact in `ledger` names: what a crash left
/// between writing one and listing it.
pub(crate) fn prune(dir: &Path, ledger: &Ledger) {
    let Ok(folders) = std::fs::read_dir(dir.join(FOLDER)) else { return };
    let files: Vec<PathBuf> =
        folders.flatten().filter_map(|folder| std::fs::read_dir(folder.path()).ok()).flat_map(|files| files.flatten().map(|f| f.path())).collect();
    for file in files {
        discard(dir, &file, ledger);
    }
}
